//! Shadowsocks 2022 入站（UDP）。
//!
//! 收包循环只做解密和分发，解析域名、发包在各会话自己的任务里做：
//! 某个域名解析慢，不会拖住同一端口上其他用户的包。加解密和防重放在 tunnel-proto 的 `ss` 里。
//!
//! 外部端口转发的出口发来的包，开头可以带 PROXY v2 头说明用户的真实地址；回包仍发给转发出口。

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::{Bytes, BytesMut};
use parking_lot::Mutex;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tunnel_proto::addr::Target;
use tunnel_proto::ss::{ReplayWindow, UdpReply, UdpRequest};

use super::shadowsocks::SsInbound;
use crate::nic::NicCounters;
use crate::outbound::canonical_addr;
use crate::proxy_protocol::{self, Parsed};
use crate::state::Shared;
use crate::udp::{self, HEADROOM};
use crate::users::Account;

/// 每个会话排队等待发出的包数，超出就丢（UDP 本来就允许丢包）。
const QUEUE: usize = 128;

struct Session {
    account: Arc<Account>,
    /// 客户端最近一次发包的地址，按收到时的原样保存，回包发到这里。
    peer: Mutex<SocketAddr>,
    window: Mutex<ReplayWindow>,
    tx: mpsc::Sender<(Target, Bytes)>,
}

#[derive(Default)]
struct Table {
    sessions: HashMap<u64, Arc<Session>>,
    /// 每个账号的会话数，按账号对象的地址计。会话持有账号，计数不为零时地址不会被复用。
    per_user: HashMap<usize, u32>,
}

fn slot(account: &Arc<Account>) -> usize {
    Arc::as_ptr(account) as usize
}

/// 外部转发的每条 UDP 流（转发出口的地址和端口）最近一次在 PROXY 头里报的真实来源。
/// 转发只在一条流的第一个包带头时，后面的包靠它找回真实来源。
#[derive(Default)]
struct Forwarded {
    flows: HashMap<SocketAddr, (SocketAddr, Instant)>,
}

impl Forwarded {
    const MAX: usize = 4096;
    const TTL: Duration = Duration::from_secs(300);

    fn remember(&mut self, flow: SocketAddr, source: SocketAddr, now: Instant) {
        if self.flows.len() >= Self::MAX && !self.flows.contains_key(&flow) {
            self.flows.retain(|_, (_, at)| now.duration_since(*at) < Self::TTL);
            if self.flows.len() >= Self::MAX {
                self.flows.clear();
            }
        }
        self.flows.insert(flow, (source, now));
    }

    fn get(&self, flow: SocketAddr, now: Instant) -> Option<SocketAddr> {
        self.flows.get(&flow).filter(|(_, at)| now.duration_since(*at) < Self::TTL).map(|(s, _)| *s)
    }

    /// 转发出口发来的包：去掉 PROXY 头，返回头的长度和真实来源。头不完整或格式不对时返回 `None`，丢包。
    fn strip(&mut self, packet: &[u8], peer: SocketAddr) -> Option<(usize, SocketAddr)> {
        let now = Instant::now();
        let (skip, reported) = match proxy_protocol::parse(packet) {
            Parsed::Header { source, len } => (len, source.map(canonical_addr)),
            Parsed::Absent => (0, None),
            Parsed::Incomplete | Parsed::Malformed => return None,
        };
        if let Some(s) = reported {
            self.remember(peer, s, now);
        }
        Some((skip, reported.or_else(|| self.get(peer, now)).unwrap_or_else(|| canonical_addr(peer))))
    }
}

/// 运行一个端口的 UDP 收包循环，直到 `stop`。`current` 返回此刻该端口对应的入站，以及发包方是不是外部转发的出口。
pub(crate) async fn run(sock: Arc<UdpSocket>, current: impl Fn(IpAddr) -> Option<(Arc<SsInbound>, bool)>, shared: Arc<Shared>, stop: CancellationToken) {
    let table = Arc::new(Mutex::new(Table::default()));
    let mut forwarded = Forwarded::default();
    let mut buf = vec![0u8; 65536 + 1024];
    loop {
        let received = tokio::select! {
            _ = stop.cancelled() => return,
            r = sock.recv_from(&mut buf) => r,
        };
        let (wire_len, peer) = match received {
            Ok(x) => x,
            // 之前发出的回包被对端拒收（ICMP）会在这里冒出来，与当前收包无关。
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => continue,
            Err(_) => {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                continue;
            }
        };
        // 端口暂时没有可用的入站（配置切换中）时丢包。
        let Some((inbound, via_forwarder)) = current(peer.ip()) else { continue };
        let (skip, source) = if via_forwarder {
            match forwarded.strip(&buf[..wire_len], peer) {
                Some(x) => x,
                None => continue,
            }
        } else {
            (0, canonical_addr(peer))
        };
        if skip > 0 {
            // 去掉头后挪回缓冲区开头：解密要求包从对齐的位置开始，挪一下比 SDK 另拷一份便宜。
            buf.copy_within(skip..wire_len, 0);
        }
        // 解密失败、时间戳不对、不认识的用户：丢掉这个包。
        let Ok(req) = inbound.decode_udp(&mut buf[..wire_len - skip]) else { continue };
        req.user.counters.nic.udp_rx(wire_len, canonical_addr(peer));

        let existing = table.lock().sessions.get(&req.session).cloned();
        let session = match existing {
            Some(s) if Arc::ptr_eq(&s.account, &req.user) => s,
            Some(_) => continue,
            None => match open(&table, &req, peer, source, &inbound, &sock, &shared, &stop) {
                Some(s) => s,
                None => continue,
            },
        };
        if !session.window.lock().accept(req.packet_id) {
            continue;
        }
        *session.peer.lock() = peer;
        let _ = session.tx.try_send((req.target, Bytes::copy_from_slice(&buf[..req.len])));
    }
}

/// `peer` 是回包发往的地址（经外部转发时是转发出口），`source` 是用户的真实地址，按它准入和记日志。
#[allow(clippy::too_many_arguments)]
fn open(
    table: &Arc<Mutex<Table>>,
    req: &UdpRequest<Arc<Account>>,
    peer: SocketAddr,
    source: SocketAddr,
    inbound: &SsInbound,
    sock: &Arc<UdpSocket>,
    shared: &Arc<Shared>,
    stop: &CancellationToken,
) -> Option<Arc<Session>> {
    let account = req.user.clone();
    let who = slot(&account);
    let cap = shared.tuning.load().udp_sessions_per_user;
    if table.lock().per_user.get(&who).is_some_and(|n| *n >= cap) {
        return None;
    }
    let permit = shared.udp_sessions.clone().try_acquire_owned().ok()?;
    let lease = account.admit(source.ip()).ok()?;

    let (tx, rx) = mpsc::channel(QUEUE);
    let session = Arc::new(Session { account, peer: Mutex::new(peer), window: Mutex::new(ReplayWindow::default()), tx });
    {
        let mut t = table.lock();
        t.sessions.insert(req.session, session.clone());
        *t.per_user.entry(who).or_default() += 1;
    }
    let reply = inbound.udp_reply(req);
    let id = req.session;
    let (table, sock, shared, stop, s) = (table.clone(), sock.clone(), shared.clone(), stop.clone(), session.clone());
    tokio::spawn(async move {
        let _permit = permit;
        let down = Down { session: &s, sock: &sock, reply, nic: &lease.account().counters.nic };
        let idle = shared.tuning.load().udp_idle;
        tokio::select! {
            _ = udp::relay(rx, down, None, &lease, source, idle, &shared) => {}
            _ = stop.cancelled() => {}
        }
        let mut t = table.lock();
        if t.sessions.get(&id).is_some_and(|x| Arc::ptr_eq(x, &s)) {
            t.sessions.remove(&id);
        }
        if let Some(n) = t.per_user.get_mut(&who) {
            *n -= 1;
            if *n == 0 {
                t.per_user.remove(&who);
            }
        }
    });
    Some(session)
}

impl udp::Source for mpsc::Receiver<(Target, Bytes)> {
    async fn recv(&mut self) -> Option<(Option<Target>, Bytes)> {
        mpsc::Receiver::recv(self).await.map(|(t, d)| (Some(t), d))
    }
}

struct Down<'a> {
    session: &'a Session,
    sock: &'a UdpSocket,
    reply: UdpReply,
    nic: &'a NicCounters,
}

impl udp::Sink for Down<'_> {
    async fn send(&self, from: SocketAddr, packet: BytesMut) -> io::Result<()> {
        let mut wire = BytesMut::new();
        self.reply.encode(&Target::from(from), &packet[HEADROOM..], &mut wire);
        let peer = *self.session.peer.lock();
        // 发不出去只丢这一个包，客户端可能换了地址再来
        if let Ok(n) = self.sock.send_to(&wire, peer).await {
            self.nic.udp_tx(n, canonical_addr(peer));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn forwarded_packets_carry_the_real_source() {
        let mut f = Forwarded::default();
        let exit = addr("198.51.100.1:40000");
        let client = addr("203.0.113.9:5353");
        let mut packet = proxy_protocol::encode(client, addr("192.0.2.1:18834"));
        let head = packet.len();
        packet.extend(b"ss2022");
        assert_eq!(f.strip(&packet, exit), Some((head, client)), "带头的包");
        assert_eq!(f.strip(b"ss2022-next", exit), Some((0, client)), "同一条流后面不带头的包");
        assert_eq!(f.strip(b"ss2022", addr("198.51.100.1:40001")), Some((0, addr("198.51.100.1:40001"))), "没见过头的流按出口算");
        assert_eq!(f.strip(&packet[..head - 1], exit), None, "头不完整就丢");
    }

    #[test]
    fn forwarded_flows_expire_and_stay_bounded() {
        let mut f = Forwarded::default();
        let t0 = Instant::now();
        f.remember(addr("198.51.100.1:1"), addr("203.0.113.9:1"), t0);
        assert!(f.get(addr("198.51.100.1:1"), t0 + Forwarded::TTL).is_none());
        for i in 0..Forwarded::MAX + 10 {
            f.remember(SocketAddr::new("198.51.100.2".parse().unwrap(), i as u16), addr("203.0.113.9:1"), t0);
        }
        assert!(f.flows.len() <= Forwarded::MAX);
    }
}
