//! Tsubasa 入站（多路复用可靠流）：
//! 每个已认证的 Tsubasa 会话通过 `TsubasaMux` 承载多条可靠逻辑流，经 `Egress` 转发并按用户账号计量。

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use pulse_api::report::{Network, Outcome};
use tokio::task::JoinHandle;
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;
use tunnel_proto::addr::Target;
use tunnel_proto::tsubasa::session::{TsubasaConfig, TsubasaServer, TsubasaServerStream};
use tunnel_proto::tsubasa::stream::{TsubasaMux, TsubasaStream};

use crate::nic::{self, MeteredTcp};
use crate::outbound::DialError;
use crate::relay::{LineCounters, Meter, relay};
use crate::state::Shared;
use crate::users::Account;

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
    let (_mux, mut rx_streams) = TsubasaMux::from_server(stream);

    loop {
        let (target, stream) = tokio::select! {
            _ = stop.cancelled() => break,
            s = rx_streams.recv() => match s {
                Some(v) => v,
                None => break,
            }
        };
        let inbound_c = inbound.clone();
        let shared_c = shared.clone();
        let stop_c = stop.clone();
        tokio::spawn(async move {
            handle_stream(stream, target, source, inbound_c, shared_c, stop_c).await;
        });
    }
}

async fn handle_stream(
    stream: TsubasaStream,
    target: Target,
    source: SocketAddr,
    inbound: Arc<TsubasaInbound>,
    shared: Arc<Shared>,
    stop: CancellationToken,
) {
    let lease = match &inbound.account {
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
            if let Some(acc) = &inbound.account {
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
            if let Some(acc) = &inbound.account {
                let outcome = match e {
                    DialError::Blocked => Outcome::Blocked,
                    ref e => Outcome::Failed(e.to_string()),
                };
                shared.access.record(acc, Network::Tcp, source, target.to_string(), None, outcome);
            }
        }
    }
}
