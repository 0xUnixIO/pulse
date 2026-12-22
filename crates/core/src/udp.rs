//! UDP 转发。各协议只负责和客户端之间收发数据报（[`Source`]、[`Sink`]），
//! 解析目标、过滤、计费、限速和闲置回收都在 [`relay`] 里，规则对所有协议一样。

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use bytes::{BufMut, Bytes, BytesMut};
use parking_lot::Mutex;
use pulse_api::report::{Network, Outcome};
use tokio::net::UdpSocket;
use tokio::time::{Instant, sleep, timeout};
use tokio_util::sync::CancellationToken;
use tunnel_proto::addr::Target;

use crate::outbound::{DialError, canonical_addr, udp_dest};
use crate::relay::Activity;
use crate::state::Shared;
use crate::users::{Account, Dir, Lease};

/// 下行数据报前面留给协议头的空位，够放下各协议中最长的头。
pub(crate) const HEADROOM: usize = tunnel_proto::anytls::HEADER + tunnel_proto::uot::MAX_IP_HEADER;
/// 会话结束后，正在写的那一包最多再等这么久；还写不完说明客户端已经不收了。
const LAST_SEND: Duration = Duration::from_secs(10);
const MAX_UDP: usize = u16::MAX as usize;

/// 从客户端收数据报。
pub(crate) trait Source: Send {
    /// 下一个数据报和它的目标；目标为 `None` 时用会话的固定目标。客户端结束时返回 `None`。
    fn recv(&mut self) -> impl Future<Output = Option<(Option<Target>, Bytes)>> + Send;
}

/// 向客户端发数据报。
pub(crate) trait Sink: Sync {
    /// `packet` 的前 [`HEADROOM`] 字节是空位，后面是数据。返回错误表示客户端不在了，会话随之结束。
    fn send(&self, from: SocketAddr, packet: BytesMut) -> impl Future<Output = io::Result<()>> + Send;
}

/// 转发一个 UDP 会话，用一个出口套接字，直到客户端结束、闲置超过 `idle` 或账号失效。
/// 有固定目标 `fixed` 时只收它的回包。
pub(crate) async fn relay(mut source: impl Source, sink: impl Sink, fixed: Option<Target>, lease: &Lease, client: SocketAddr, idle: Duration, shared: &Shared) {
    let Ok(out) = shared.egress.udp_socket() else { return };
    let v6 = out.local_addr().is_ok_and(|a| a.is_ipv6());
    let act = Activity::new();
    let nic = &lease.account().counters.nic;
    let peer = Mutex::new(None);
    let up = async {
        let mut names = Resolved::default();
        while let Some((target, payload)) = source.recv().await {
            act.touch();
            let Some(target) = target.as_ref().or(fixed.as_ref()) else { continue };
            let Some(to) = names.get(target, shared, lease.account(), client).await else { continue };
            if fixed.is_some() {
                *peer.lock() = Some(to);
            }
            lease.charge(Dir::Up, payload.len()).await;
            // 目标不可达之类的错误只影响这一个包。
            if out.send_to(&payload, udp_dest(v6, to)).await.is_ok() {
                nic.udp_tx(payload.len(), to);
            }
        }
    };
    let stop = CancellationToken::new();
    let down = async {
        loop {
            let (packet, from) = tokio::select! {
                r = recv(&out) => match r { Ok(p) => p, Err(_) => return },
                _ = stop.cancelled() => return,
            };
            let from = canonical_addr(from);
            let len = packet.len() - HEADROOM;
            nic.udp_rx(len, from);
            if shared.egress.is_blocked(from.ip()) || (fixed.is_some() && *peer.lock() != Some(from)) {
                continue;
            }
            act.touch();
            tokio::select! {
                _ = lease.charge(Dir::Down, len) => {}
                _ = stop.cancelled() => return,
            }
            // 客户端的一条连接上可能还有别的流，写到一半停下会毁掉整条连接，所以会话结束时先把这一包写完
            tokio::select! {
                r = sink.send(from, packet) => if r.is_err() { return },
                _ = async { stop.cancelled().await; sleep(LAST_SEND).await } => return,
            }
        }
    };
    tokio::pin!(down);
    tokio::select! {
        _ = &mut down => return,
        _ = up => {}
        _ = act.idle(idle) => {}
        _ = lease.ended() => {}
    }
    stop.cancel();
    down.await;
}

/// 有包可读时才分配缓冲；前 [`HEADROOM`] 字节留给包头。
async fn recv(sock: &UdpSocket) -> io::Result<(BytesMut, SocketAddr)> {
    loop {
        sock.readable().await?;
        let mut buf = BytesMut::with_capacity(HEADROOM + MAX_UDP);
        buf.put_bytes(0, HEADROOM);
        match sock.try_recv_buf_from(&mut buf) {
            Ok((_, from)) => return Ok((buf, from)),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            // 之前发出的包被对端拒收（ICMP）会在这里冒出来，与当前收包无关。
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => continue,
            Err(e) => return Err(e),
        }
    }
}

/// 一个 UDP 会话内的域名解析结果。失败短暂缓存，免得同一个坏域名被反复解析。
#[derive(Default)]
struct Resolved {
    map: HashMap<Target, (Option<SocketAddr>, Instant)>,
}

impl Resolved {
    const MAX: usize = 1024;

    async fn get(&mut self, t: &Target, shared: &Shared, account: &Account, source: SocketAddr) -> Option<SocketAddr> {
        let now = Instant::now();
        if let Some((addr, until)) = self.map.get(t)
            && *until > now
        {
            return *addr;
        }
        let first = !self.map.contains_key(t);
        let (addr, ttl, outcome) = match timeout(Duration::from_secs(10), shared.egress.resolve(t)).await {
            Ok(Ok(addrs)) => (Some(addrs[0]), Duration::from_secs(600), Outcome::Ok),
            Ok(Err(DialError::Blocked)) => (None, Duration::from_secs(600), Outcome::Blocked),
            Ok(Err(e)) => (None, Duration::from_secs(5), Outcome::Failed(e.to_string())),
            Err(_) => (None, Duration::from_secs(5), Outcome::Failed("resolve timed out".into())),
        };
        if first {
            shared.access.record(account, Network::Udp, source, t.to_string(), addr.map(|a| a.ip()), outcome);
        }
        if self.map.len() >= Self::MAX {
            self.map.retain(|_, (_, until)| *until > now);
            if self.map.len() >= Self::MAX {
                self.map.clear();
            }
        }
        self.map.insert(t.clone(), (addr, now + ttl));
        addr
    }
}
