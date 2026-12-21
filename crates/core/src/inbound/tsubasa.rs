//! Tsubasa 入站（UDP 隧道）：
//! 每个已认证的 Tsubasa 会话承载 `[SOCKS Target | UDP Payload]` 数据报，通过 `Egress` 转发并按用户账号计量。

use std::io::{self, Cursor};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use bytes::{BufMut, BytesMut};
use parking_lot::Mutex;
use pulse_api::report::{Network, Outcome};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;
use tunnel_proto::addr::{self, SOCKS, Target};
use tunnel_proto::tsubasa::session::{TsubasaConfig, TsubasaServer, TsubasaServerStream};

use super::uot::Resolved;
use crate::outbound::{canonical_addr, udp_dest};
use crate::state::Shared;
use crate::users::{Account, Dir};

/// 面板下发的 Tsubasa 参数。变了就要换掉监听（PSK、混淆等在绑定时固定）。
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct TsubasaSpec {
    pub key: String,
    pub fec: bool,
    pub harq: bool,
    pub obfs: bool,
    pub pq: bool,
}

impl TsubasaSpec {
    /// 派生会话配置。PSK 走 Argon2id（64 MiB），慢，只在参数变了时调用。
    pub fn config(&self) -> TsubasaConfig {
        let mut cfg = TsubasaConfig::from_password(&self.key);
        cfg.fec = self.fec;
        cfg.harq = self.harq;
        cfg.obfs = self.obfs;
        cfg.pq = self.pq;
        cfg
    }
}

pub(crate) struct TsubasaInbound {
    pub spec: TsubasaSpec,
    pub cfg: TsubasaConfig,
    /// 该入站归属的计费账号（若配置了用户则记入首位授权用户）。
    pub account: Option<Arc<Account>>,
}

/// 端口上正在跑的 Tsubasa 服务。
pub(crate) struct TsubasaRun {
    tag: Arc<str>,
    spec: TsubasaSpec,
    stop: CancellationToken,
    done: JoinHandle<()>,
}

/// 让端口按当前入站配置提供 Tsubasa：没在跑、换了入站、参数（密钥等）变了，或上次没起来，就（重新）启动。
/// 重启时旧服务连同它的会话一起停掉，旧密钥立即失效；参数没变（如只改了用户）则什么都不动，会话不断。
pub(crate) fn ensure(slot: &Mutex<Option<TsubasaRun>>, parent: &CancellationToken, bind: Option<IpAddr>, port: u16, tag: Arc<str>, shared: &Arc<Shared>) {
    let Some(spec) = shared.tsubasa(&tag).map(|ib| ib.spec.clone()) else { return };
    let mut slot = slot.lock();
    if slot.as_ref().is_some_and(|r| r.tag == tag && r.spec == spec && !r.done.is_finished()) {
        return;
    }
    let prev = slot.take().map(|r| {
        r.stop.cancel();
        r.done
    });
    let stop = parent.child_token();
    let done = tokio::spawn(run(bind, port, tag.clone(), shared.clone(), stop.clone(), prev));
    *slot = Some(TsubasaRun { tag, spec, stop, done });
}

/// 停掉端口上的 Tsubasa 服务（端口不再是 Tsubasa 了）。
pub(crate) fn halt(slot: &Mutex<Option<TsubasaRun>>) {
    if let Some(r) = slot.lock().take() {
        r.stop.cancel();
    }
}

/// 旧服务丢弃后，它的收包任务和会话要过一会儿才放开端口。
const REBIND_ATTEMPTS: u32 = 50;
const REBIND_WAIT: Duration = Duration::from_millis(100);

/// 在指定端口启动 Tsubasa UDP 服务循环，直到 `stop` 取消。`prev` 是同一端口上被换下的旧服务，等它退出后再绑定。
async fn run(bind: Option<IpAddr>, port: u16, inbound_tag: Arc<str>, shared: Arc<Shared>, stop: CancellationToken, prev: Option<JoinHandle<()>>) {
    if let Some(prev) = prev {
        let _ = prev.await;
    }
    let Some(ib) = shared.tsubasa(&inbound_tag) else {
        tracing::warn!("tsubasa inbound {inbound_tag} missing");
        return;
    };

    let addrs = match bind {
        Some(ip) => vec![SocketAddr::new(ip, port)],
        None => vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port)],
    };

    let mut attempt = 0;
    let server = loop {
        if stop.is_cancelled() {
            return;
        }
        match TsubasaServer::bind(addrs.clone(), ib.cfg.clone()).await {
            Ok(s) => break s,
            Err(e) if e.kind() == io::ErrorKind::AddrInUse && attempt < REBIND_ATTEMPTS => {
                attempt += 1;
                sleep(REBIND_WAIT).await;
            }
            Err(e) => {
                tracing::error!("tsubasa bind port {port} failed: {e}");
                return;
            }
        }
    };

    loop {
        let stream = tokio::select! {
            _ = stop.cancelled() => return,
            r = server.accept() => match r {
                Ok(s) => s,
                Err(_) => return,
            },
        };
        let ib_c = shared.tsubasa(&inbound_tag).unwrap_or_else(|| ib.clone());
        let shared_c = shared.clone();
        let stop_c = stop.clone();
        tokio::spawn(async move {
            handle_session(stream, ib_c, shared_c, stop_c).await;
        });
    }
}

async fn handle_session(stream: TsubasaServerStream, inbound: Arc<TsubasaInbound>, shared: Arc<Shared>, stop: CancellationToken) {
    let source = stream.peer_addr();
    let lease = match &inbound.account {
        Some(acc) => match acc.admit(source.ip()) {
            Ok(l) => Some(l),
            Err(e) => {
                shared.access.record(acc, Network::Udp, source, "tsubasa".into(), None, Outcome::Rejected(e.to_string()));
                return;
            }
        },
        None => None,
    };

    let Ok(out_sock) = shared.egress.udp_socket() else {
        return;
    };
    let v6 = out_sock.local_addr().is_ok_and(|a| a.is_ipv6());
    let out_sock = Arc::new(out_sock);
    let stream = Arc::new(stream);
    let (tx_reply, mut rx_reply) = mpsc::channel::<Vec<u8>>(256);

    // 上游回包 -> Tsubasa 隧道
    let out_r = out_sock.clone();
    let idle = shared.tuning.load().udp_idle;
    let shared_r = shared.clone();
    let acc_r = inbound.account.clone();
    let recv_task = tokio::spawn(async move {
        let mut buf = vec![0u8; 65536];
        while let Ok(Ok((n, from))) = timeout(idle, out_r.recv_from(&mut buf)).await {
            let from = canonical_addr(from);
            if shared_r.egress.is_blocked(from.ip()) {
                continue;
            }
            if let Some(acc) = &acc_r {
                acc.counters.nic.udp_rx(n, from);
            }
            let mut pkt = BytesMut::with_capacity(64 + n);
            let target = Target::from(from);
            let mut hdr = Vec::with_capacity(32);
            addr::write(&mut hdr, &target, SOCKS);
            pkt.extend_from_slice(&hdr);
            pkt.put_slice(&buf[..n]);
            if tx_reply.send(pkt.to_vec()).await.is_err() {
                break;
            }
        }
    });

    let stream_tx = stream.clone();
    let send_task = tokio::spawn(async move {
        while let Some(pkt) = rx_reply.recv().await {
            if stream_tx.send(&pkt).await.is_err() {
                break;
            }
        }
    });

    // Tsubasa 隧道 -> 上游 UDP
    let mut names = Resolved::default();
    loop {
        let datagram = tokio::select! {
            _ = stop.cancelled() => break,
            d = stream.recv() => match d {
                Some(v) => v,
                None => break,
            }
        };
        let mut cur = Cursor::new(datagram.as_slice());
        let Ok(target) = addr::read(&mut cur, SOCKS).await else {
            continue;
        };
        let pos = cur.position() as usize;
        let payload = &datagram[pos..];
        let Some(to) = (match &lease {
            Some(l) => names.get(&target, &shared, l.account(), source).await,
            None => shared.egress.resolve(&target).await.ok().and_then(|v| v.into_iter().next()),
        }) else {
            continue;
        };
        if let Some(l) = &lease {
            l.charge(Dir::Up, payload.len()).await;
            l.account().counters.nic.udp_tx(payload.len(), to);
        }
        let _ = out_sock.send_to(payload, udp_dest(v6, to)).await;
    }

    recv_task.abort();
    send_task.abort();
}
