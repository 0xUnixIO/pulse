//! Tsubasa 入站：每个已认证的会话通过 `TsubasaMux` 承载多条 TCP 流和 UDP 流，经 `Egress` 转发并按用户账号计量。

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use parking_lot::Mutex;
use pulse_api::report::{Network, Outcome};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinHandle;
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;
use tunnel_proto::addr::Target;
use tunnel_proto::tsubasa::session::{TsubasaConfig, TsubasaServer, TsubasaServerStream};
use tunnel_proto::tsubasa::stream::{TsubasaMux, TsubasaStream, TsubasaUdp};

use crate::nic::{self, MeteredTcp};
use crate::outbound::DialError;
use crate::relay::{LineCounters, Meter, relay};
use crate::state::Shared;
use crate::udp::{self, HEADROOM};
use crate::users::Account;

/// 面板下发的 Tsubasa 参数。变了就要换掉监听（PSK、混淆等在绑定时固定）。
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct TsubasaSpec {
    pub key: String,
    pub fec: bool,
    pub harq: bool,
    pub obfs: bool,
    pub pq: bool,
    /// 认不出的 QUIC 来客转给的网站。
    pub site: Option<String>,
}

impl TsubasaSpec {
    /// 派生会话配置。PSK 走 Argon2id（64 MiB），慢，只在参数变了时调用。
    pub fn config(&self) -> TsubasaConfig {
        let mut cfg = TsubasaConfig::from_password(&self.key);
        cfg.fec = self.fec;
        cfg.harq = self.harq;
        cfg.obfs = self.obfs;
        cfg.pq = self.pq;
        cfg.site = self.site.clone();
        cfg
    }
}

pub(crate) struct TsubasaInbound {
    pub spec: TsubasaSpec,
    pub cfg: TsubasaConfig,
    /// `(uid, user_psk)` 列表，传给 `TsubasaServer` 做多用户认证。
    pub users: Vec<(u64, [u8; 32])>,
    /// `secret -> psk` 缓存，只改用户时避免对已有用户重跑 Argon2id。
    pub user_psks: HashMap<String, [u8; 32]>,
    /// `uid -> 计费账号` 映射。
    pub accounts: HashMap<u64, Arc<Account>>,
    /// 客户端直接用入站共享 `spec.key` 连入时的兜底计费账号（`uid == 0`）。
    pub account: Option<Arc<Account>>,
}

impl TsubasaInbound {
    fn account_for(&self, uid: u64) -> Option<Arc<Account>> {
        if uid == 0 { self.account.clone() } else { self.accounts.get(&uid).cloned() }
    }
}

/// 端口上正在跑的 Tsubasa 服务。
pub(crate) struct TsubasaRun {
    tag: Arc<str>,
    spec: TsubasaSpec,
    tx_users: watch::Sender<Vec<(u64, [u8; 32])>>,
    stop: CancellationToken,
    done: JoinHandle<()>,
}

/// 让端口按当前入站配置提供 Tsubasa：没在跑、换了入站、参数（密钥等）变了，或上次没起来，就（重新）启动。
/// 重启时旧服务连同它的会话一起停掉，旧密钥立即失效；参数没变（只改了用户列表）则热更新密钥表，已有会话不断。
pub(crate) fn ensure(slot: &Mutex<Option<TsubasaRun>>, parent: &CancellationToken, bind: Option<IpAddr>, port: u16, tag: Arc<str>, shared: &Arc<Shared>) {
    let Some(ib) = shared.tsubasa(&tag) else { return };
    let spec = ib.spec.clone();
    let mut slot = slot.lock();
    if let Some(r) = slot.as_ref()
        && r.tag == tag
        && r.spec == spec
        && !r.done.is_finished()
    {
        let _ = r.tx_users.send(ib.users.clone());
        return;
    }
    let prev = slot.take().map(|r| {
        r.stop.cancel();
        r.done
    });
    let (tx_users, rx_users) = watch::channel(ib.users.clone());
    let stop = parent.child_token();
    let done = tokio::spawn(run(bind, port, tag.clone(), shared.clone(), rx_users, stop.clone(), prev));
    *slot = Some(TsubasaRun { tag, spec, tx_users, stop, done });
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
async fn run(
    bind: Option<IpAddr>,
    port: u16,
    inbound_tag: Arc<str>,
    shared: Arc<Shared>,
    mut rx_users: watch::Receiver<Vec<(u64, [u8; 32])>>,
    stop: CancellationToken,
    prev: Option<JoinHandle<()>>,
) {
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

    let initial_users = rx_users.borrow_and_update().clone();
    let mut attempt = 0;
    let server = loop {
        if stop.is_cancelled() {
            return;
        }
        match TsubasaServer::bind_multi(addrs.clone(), ib.cfg.clone(), initial_users.clone()).await {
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
            Ok(()) = rx_users.changed() => {
                let users = rx_users.borrow_and_update().clone();
                server.set_users(users);
                continue;
            }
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
    let account = inbound.account_for(stream.user_id());
    let (mux, mut rx_streams) = TsubasaMux::from_server(stream);
    let udp_flows = Arc::new(Semaphore::new(shared.tuning.load().udp_sessions_per_user as usize));

    loop {
        let (target, stream) = tokio::select! {
            _ = stop.cancelled() => break,
            s = rx_streams.recv() => match s {
                Some(v) => v,
                None => break,
            },
            u = mux.accept_udp() => {
                let Some((target, flow)) = u else { break };
                // 没有账号可记，或超出上限：放掉，客户端那头随即关闭
                if let Some(acc) = account.clone()
                    && let Ok(permit) = udp_flows.clone().try_acquire_owned()
                {
                    let (shared, stop) = (shared.clone(), stop.clone());
                    tokio::spawn(async move {
                        let _permit = permit;
                        tokio::select! {
                            _ = serve_udp(flow, target, source, acc, shared) => {}
                            _ = stop.cancelled() => {}
                        }
                    });
                }
                continue;
            }
        };
        let account_c = account.clone();
        let shared_c = shared.clone();
        let stop_c = stop.clone();
        tokio::spawn(async move {
            handle_stream(stream, target, source, account_c, shared_c, stop_c).await;
        });
    }
}

async fn handle_stream(stream: TsubasaStream, target: Target, source: SocketAddr, account: Option<Arc<Account>>, shared: Arc<Shared>, stop: CancellationToken) {
    let lease = match &account {
        Some(acc) => match acc.admit(source.ip()) {
            Ok(l) => Some(l),
            Err(e) => {
                shared.access.record(acc, Network::Tcp, source, target.to_string(), None, Outcome::Rejected(e.to_string()));
                return;
            }
        },
        None => None,
    };

    match shared.egress.connect(&target).await {
        Ok((remote, addr)) => {
            if let Some(acc) = &account {
                shared.access.record(acc, Network::Tcp, source, target.to_string(), Some(addr.ip()), Outcome::Ok);
            }
            if let Some(l) = lease {
                let remote = MeteredTcp::new(remote, nic::owned(&l.account().counters.nic), &shared.nic);
                let end = relay(stream, remote, Meter::User(&l), shared.idle(), l.ended()).await;
                tracing::debug!(%target, ?end, "tsubasa 流结束");
            } else {
                let line = LineCounters::default();
                let end = relay(stream, remote, Meter::Line(&line), shared.idle(), stop.cancelled()).await;
                tracing::debug!(%target, ?end, "tsubasa 流结束");
            }
        }
        Err(e) => {
            if let Some(acc) = &account {
                let outcome = match e {
                    DialError::Blocked => Outcome::Blocked,
                    ref e => Outcome::Failed(e.to_string()),
                };
                shared.access.record(acc, Network::Tcp, source, target.to_string(), None, outcome);
            }
        }
    }
}

async fn serve_udp(flow: TsubasaUdp, target: Target, source: SocketAddr, account: Arc<Account>, shared: Arc<Shared>) {
    let Ok(_permit) = shared.udp_sessions.clone().try_acquire_owned() else { return };
    let lease = match account.admit(source.ip()) {
        Ok(l) => l,
        Err(e) => {
            shared.access.record(&account, Network::Udp, source, target.to_string(), None, Outcome::Rejected(e.to_string()));
            return;
        }
    };
    let idle = shared.tuning.load().udp_idle;
    udp::relay(&flow, &flow, Some(target), &lease, source, idle, &shared).await;
}

impl udp::Source for &TsubasaUdp {
    async fn recv(&mut self) -> Option<(Option<Target>, Bytes)> {
        TsubasaUdp::recv(self).await.map(|d| (None, d))
    }
}

impl udp::Sink for &TsubasaUdp {
    async fn send(&self, _from: SocketAddr, packet: BytesMut) -> io::Result<()> {
        TsubasaUdp::send(self, &packet[HEADROOM..])
    }
}
