//! 与面板的长连接。断线后自动重连；连上后发 Hello，定期上报用量，续发访问记录，处理面板的请求。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use pulse_api::wire::{DEAD_AFTER, FrameError, NodeMessage, PanelMessage, USAGE_INTERVAL};
use pulse_link::LinkError;
use pulse_link::frame::{FrameReader, FrameWriter, encode};
use pulse_link::tls::{Identity, certs_from_pem, client_config};
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use socket2::{SockRef, TcpKeepalive};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::{MissedTickBehavior, interval, timeout};
use tokio_rustls::TlsConnector;
use tokio_util::sync::CancellationToken;

use crate::handler;
use crate::node::Node;
use crate::settings::Settings;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// 连接保持这么久才算稳定，之后再断开就从最短间隔重新开始重连。
const STABLE_AFTER: Duration = Duration::from_secs(10);
const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(60);

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("读取身份证书失败: {0}")]
    Identity(String),
    #[error("连接面板失败: {0}")]
    Connect(std::io::Error),
    #[error("连接面板超时")]
    Timeout,
    #[error("TLS 握手失败: {0}")]
    Handshake(std::io::Error),
    #[error(transparent)]
    Link(#[from] LinkError),
    #[error("{} 秒没有收到面板的消息", DEAD_AFTER.as_secs())]
    Dead,
    #[error("发送已停止")]
    Closed,
}

impl From<FrameError> for SessionError {
    fn from(e: FrameError) -> Self {
        Self::Link(e.into())
    }
}

/// 发往面板的消息队列，各处理任务共用。
#[derive(Clone)]
pub struct Outbox(mpsc::Sender<Vec<u8>>);

impl Outbox {
    pub async fn send(&self, msg: &NodeMessage) -> Result<(), SessionError> {
        let frame = encode(msg)?;
        self.0.send(frame).await.map_err(|_| SessionError::Closed)
    }
}

pub type Requests = Arc<Mutex<HashMap<u64, CancellationToken>>>;

pub async fn run(node: Arc<Node>) {
    let mut backoff = BACKOFF_MIN;
    loop {
        let mut established = None;
        let result = session(&node, &mut established).await;
        node.panel_connected.store(false, std::sync::atomic::Ordering::Relaxed);
        match result {
            Ok(()) => tracing::info!("面板关闭了连接"),
            Err(e) => tracing::warn!("与面板的连接中断: {e}"),
        }
        if established.is_some_and(|t: Instant| t.elapsed() >= STABLE_AFTER) {
            backoff = BACKOFF_MIN;
        }
        let wait = backoff.mul_f64(rand::random_range(0.8..1.2));
        tracing::info!("{:.1} 秒后重连", wait.as_secs_f64());
        tokio::time::sleep(wait).await;
        backoff = (backoff * 2).min(BACKOFF_MAX);
    }
}

fn load_tls(s: &Settings) -> Result<Arc<ClientConfig>, SessionError> {
    let read = |p: &std::path::Path| std::fs::read(p).map_err(|e| SessionError::Identity(format!("{}: {e}", p.display())));
    let ca = certs_from_pem(&read(&s.ca_file)?, "CA 文件").map_err(|e| SessionError::Identity(e.to_string()))?;
    let me = Identity::from_pem(&read(&s.cert_file)?, &read(&s.key_file)?).map_err(|e| SessionError::Identity(e.to_string()))?;
    client_config(&ca, me).map_err(|e| SessionError::Identity(e.to_string()))
}

async fn session(node: &Arc<Node>, established: &mut Option<Instant>) -> Result<(), SessionError> {
    let s = &node.settings;
    let tls = load_tls(s)?;
    let name = ServerName::try_from(s.panel_name.clone()).map_err(|e| SessionError::Identity(e.to_string()))?;
    let tcp = timeout(CONNECT_TIMEOUT, TcpStream::connect(&s.panel_addr)).await.map_err(|_| SessionError::Timeout)?.map_err(SessionError::Connect)?;
    let _ = tcp.set_nodelay(true);
    let ka = TcpKeepalive::new().with_time(Duration::from_secs(30)).with_interval(Duration::from_secs(10));
    let _ = SockRef::from(&tcp).set_tcp_keepalive(&ka);
    let stream =
        timeout(CONNECT_TIMEOUT, TlsConnector::from(tls).connect(name, tcp)).await.map_err(|_| SessionError::Timeout)?.map_err(SessionError::Handshake)?;
    let (rd, wr) = tokio::io::split(stream);

    // 读写各用一个任务：读到一半的消息不会因为别的事件被打断。
    let stop = CancellationToken::new();
    let _stop = stop.clone().drop_guard();
    let (tx, mut outgoing) = mpsc::channel::<Vec<u8>>(256);
    let (incoming_tx, mut incoming) = mpsc::channel::<Result<PanelMessage, SessionError>>(64);
    let writer = {
        let stop = stop.clone();
        tokio::spawn(async move {
            let mut w = FrameWriter::new(wr);
            loop {
                tokio::select! {
                    _ = stop.cancelled() => return,
                    frame = outgoing.recv() => match frame {
                        Some(f) if w.write_encoded(&f).await.is_ok() => {}
                        _ => return stop.cancel(),
                    },
                }
            }
        })
    };
    let reader = {
        let stop = stop.clone();
        tokio::spawn(async move {
            let mut r = FrameReader::new(rd);
            loop {
                let msg = tokio::select! {
                    _ = stop.cancelled() => return,
                    m = timeout(DEAD_AFTER, r.read::<PanelMessage>()) => m,
                };
                let item = match msg {
                    Err(_) => Err(SessionError::Dead),
                    Ok(Err(e)) => Err(e.into()),
                    Ok(Ok(None)) => return,
                    Ok(Ok(Some(m))) => Ok(m),
                };
                let last = item.is_err();
                if incoming_tx.send(item).await.is_err() || last {
                    return;
                }
            }
        })
    };
    let _tasks = AbortOnDrop([writer, reader]);

    let out = Outbox(tx);
    out.send(&NodeMessage::Hello(node.hello())).await?;
    *established = Some(Instant::now());
    node.panel_connected.store(true, std::sync::atomic::Ordering::Relaxed);
    tracing::info!(revision = node.core.revision(), "已连上面板");

    let requests: Requests = Arc::default();
    let mut usage = interval(USAGE_INTERVAL);
    usage.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut access = interval(Duration::from_secs(1));
    access.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut access_in_flight = false;
    loop {
        tokio::select! {
            _ = stop.cancelled() => return Err(SessionError::Closed),
            msg = incoming.recv() => match msg {
                None => return Ok(()),
                Some(Err(e)) => return Err(e),
                Some(Ok(PanelMessage::Ping { nonce })) => out.send(&NodeMessage::Pong { nonce }).await?,
                Some(Ok(PanelMessage::AccessAck { next })) => {
                    node.access_acked(next);
                    access_in_flight = false;
                    access.reset_immediately();
                }
                Some(Ok(PanelMessage::Request(req))) => {
                    let token = stop.child_token();
                    requests.lock().insert(req.id, token.clone());
                    tokio::spawn(handler::handle(node.clone(), req, out.clone(), token, requests.clone()));
                }
                Some(Ok(PanelMessage::Cancel { id })) => {
                    if let Some(t) = requests.lock().get(&id) {
                        t.cancel();
                    }
                }
            },
            _ = usage.tick() => out.send(&NodeMessage::Usage(node.usage_report())).await?,
            _ = access.tick(), if !access_in_flight => {
                if let Some(batch) = node.access_batch() {
                    out.send(&NodeMessage::Access(batch)).await?;
                    access_in_flight = true;
                }
            }
        }
    }
}

struct AbortOnDrop<const N: usize>([tokio::task::JoinHandle<()>; N]);

impl<const N: usize> Drop for AbortOnDrop<N> {
    fn drop(&mut self) {
        for t in &self.0 {
            t.abort();
        }
    }
}
