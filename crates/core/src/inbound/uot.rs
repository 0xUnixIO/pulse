//! AnyTLS 流里承载的 UDP（UDP-over-TCP）。一个流就是一个 UDP 会话，用一个出口套接字。

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::{BufMut, BytesMut};
use pulse_api::report::{Network, Outcome};
use tokio::io::AsyncWrite;
use tokio::net::UdpSocket;
use tokio::time::{Instant, timeout};
use tunnel_proto::addr::Target;
use tunnel_proto::anytls::HEADER;
use tunnel_proto::anytls::server::Stream;
use tunnel_proto::uot::{self, Version};

use crate::outbound::{DialError, canonical_addr, udp_dest};
use crate::relay::Activity;
use crate::state::Shared;
use crate::users::{Account, Dir, Lease};

/// 下行包头最长：AnyTLS 帧头 + UoT 包头（来源总是 IP）。
pub(crate) const DOWN_HEADROOM: usize = HEADER + uot::MAX_IP_HEADER;
const MAX_UDP: usize = u16::MAX as usize;

pub(crate) async fn serve<W>(mut s: Stream<W>, v: Version, lease: Lease, source: SocketAddr, shared: Arc<Shared>)
where
    W: AsyncWrite + Unpin + Send + 'static,
{
    let writer = s.writer();
    let fixed = match timeout(Duration::from_secs(10), uot::read_request(&mut s, v)).await {
        Ok(Ok(f)) => f,
        _ => {
            let _ = writer.finish().await;
            return;
        }
    };
    let Ok(sock) = shared.egress.udp_socket() else {
        let _ = writer.finish().await;
        return;
    };
    let v6 = sock.local_addr().is_ok_and(|a| a.is_ipv6());
    let act = Activity::new();
    let mut names = Resolved::default();
    let nic = lease.account().counters.nic.clone();

    let up = async {
        let mut payload = Vec::new();
        loop {
            let Ok(dest) = uot::read_packet(&mut s, fixed.as_ref(), &mut payload).await else { return };
            act.touch();
            let target = dest.as_ref().or(fixed.as_ref()).expect("固定目标或逐包地址必有其一");
            let Some(to) = names.get(target, &shared, lease.account(), source).await else { continue };
            lease.charge(Dir::Up, payload.len()).await;
            // 目标不可达之类的错误只影响这一个包。
            if sock.send_to(&payload, udp_dest(v6, to)).await.is_ok() {
                nic.udp_tx(payload.len(), to);
            }
        }
    };
    let down = async {
        loop {
            let Ok((mut buf, from)) = recv(&sock).await else { return };
            let from = canonical_addr(from);
            nic.udp_rx(buf.len() - DOWN_HEADROOM, from);
            if shared.egress.is_blocked(from.ip()) {
                continue;
            }
            act.touch();
            let n = buf.len() - DOWN_HEADROOM;
            lease.charge(Dir::Down, n).await;
            let mut head = Vec::with_capacity(DOWN_HEADROOM);
            let src = Target::from(from);
            uot::put_packet_header(&mut head, fixed.is_none().then_some(&src), n as u16);
            let start = DOWN_HEADROOM - HEADER - head.len();
            buf[start + HEADER..DOWN_HEADROOM].copy_from_slice(&head);
            if writer.send_prefixed(&mut buf[start..]).await.is_err() {
                return;
            }
        }
    };
    let idle = shared.idle().min(shared.tuning.load().udp_idle);
    tokio::select! {
        _ = up => {}
        _ = down => {}
        _ = act.idle(idle) => {}
        _ = lease.ended() => {}
    }
    let _ = writer.finish().await;
}

/// 有包可读时才分配缓冲；前 [`DOWN_HEADROOM`] 字节留给包头。
pub(crate) async fn recv(sock: &UdpSocket) -> io::Result<(BytesMut, SocketAddr)> {
    loop {
        sock.readable().await?;
        let mut buf = BytesMut::with_capacity(DOWN_HEADROOM + MAX_UDP);
        buf.put_bytes(0, DOWN_HEADROOM);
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
pub(crate) struct Resolved {
    map: HashMap<Target, (Option<SocketAddr>, Instant)>,
}

impl Resolved {
    const MAX: usize = 1024;

    pub async fn get(&mut self, t: &Target, shared: &Shared, account: &Account, source: SocketAddr) -> Option<SocketAddr> {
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
