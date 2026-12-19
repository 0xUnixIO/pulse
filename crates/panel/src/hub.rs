//! 节点长连接。节点用注册时签发的证书连上面板（与网页同一个端口，TLS），面板据证书 CN 认出节点。
//! 连接上：
//! - 面板下发配置（数据有变、节点刚连上、或每分钟检查发现有到期之类的变化时）；
//! - 节点每 30 秒报一次用量，面板记账；访问记录随产生随报，面板入库后确认；
//! - 管理操作（状态、日志、升级、证书续期）作为请求发给节点，按编号对应答复。

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use pulse_api::report::{AccessBatch, Network, Outcome};
use pulse_api::wire::{self, Answer, Call, Hello, Item, NodeMessage, PanelMessage, Reply, Request, StreamItem, UsageReport};
use pulse_link::frame::{FrameReader, FrameWriter};
use socket2::{SockRef, TcpKeepalive};
use tokio::net::TcpStream;
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::time::{MissedTickBehavior, interval, timeout};
use tokio_util::sync::CancellationToken;

use crate::accounting::{self, Live};
use crate::ca::NodeCa;
use crate::nodecfg::{self, Snapshot};
use crate::state::AppState;

/// 握手和第一条消息的时限。
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
/// 下发配置等节点答复的时限：绑端口、加载证书都在节点本机，很快。
const APPLY_TIMEOUT: Duration = Duration::from_secs(60);
/// 每隔这么久重新核对一次配置：用户到期、证书续上等不经过“数据变了”通知的变化靠它发现。
const RECHECK_INTERVAL: Duration = Duration::from_secs(60);
/// 节点证书剩余有效期少于这个就续期。
const RENEW_BEFORE: Duration = Duration::from_secs(30 * 86400);
/// 在线人数、设备数写库的间隔。
const LIVE_FLUSH_INTERVAL: Duration = Duration::from_secs(30);
/// 配置快照最长复用多久（期间数据有变会立即重读）。
const SNAPSHOT_MAX_AGE: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct Hub {
    tls: OnceLock<Arc<rustls::ServerConfig>>,
    ca: OnceLock<Arc<NodeCa>>,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    live: Mutex<Live>,
    snapshot: tokio::sync::Mutex<Option<CachedSnapshot>>,
    pub metrics: Metrics,
}

struct CachedSnapshot {
    version: u64,
    at: Instant,
    snap: Arc<Snapshot>,
}

/// 计数器，导出给 Grafana（见 metrics.rs）。
#[derive(Default)]
pub struct Metrics {
    pub push_usage_total: AtomicU64,
    pub reconnect_total: AtomicU64,
}

#[derive(Debug, thiserror::Error)]
pub enum CallError {
    #[error("节点不在线")]
    Offline,
    #[error("节点没有及时答复")]
    Timeout,
    #[error("与节点的连接断开了")]
    Closed,
    #[error("{0}")]
    Node(String),
}

/// 一条在线的节点连接。
pub struct Session {
    pub node_id: String,
    pub hello: Hello,
    pub peer: SocketAddr,
    pub connected_at: DateTime<Utc>,
    out: mpsc::Sender<Vec<u8>>,
    pending: Mutex<HashMap<u64, Pending>>,
    next_id: AtomicU64,
    stop: CancellationToken,
    /// 节点当前生效的配置版本。
    revision: AtomicU64,
    /// 最近一次下发的结果。
    pub apply: Mutex<ApplyStatus>,
    /// 要求立即重新下发（不管内容变没变）。
    force: Notify,
}

#[derive(Clone, Debug, Default)]
pub struct ApplyStatus {
    pub last_error: Option<String>,
    pub warnings: Vec<String>,
    pub applied_at: Option<DateTime<Utc>>,
}

struct Pending {
    reply: oneshot::Sender<Result<Answer, String>>,
    items: Option<mpsc::Sender<StreamItem>>,
}

impl Hub {
    /// 启用节点通道。没有节点 CA 时不调用：节点连不上，面板其他功能照常。
    pub fn init(&self, ca: NodeCa) -> Result<(), String> {
        let tls = ca.link_server_config()?;
        let _ = self.tls.set(tls);
        let _ = self.ca.set(Arc::new(ca));
        Ok(())
    }

    pub fn ca(&self) -> Option<&Arc<NodeCa>> {
        self.ca.get()
    }

    /// 节点此刻是否连着面板。
    pub fn is_online(&self, node_id: &str) -> bool {
        self.sessions.lock().contains_key(node_id)
    }

    pub fn online_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.sessions.lock().keys().cloned().collect();
        ids.sort();
        ids
    }

    pub fn session(&self, node_id: &str) -> Option<Arc<Session>> {
        self.sessions.lock().get(node_id).cloned()
    }

    /// 发一个请求给节点并等答复。
    pub async fn call(&self, node_id: &str, call: Call, wait: Duration) -> Result<Answer, CallError> {
        let Some(s) = self.session(node_id) else {
            return Err(CallError::Offline);
        };
        s.call(call, wait).await
    }

    /// 发一个会持续推送内容的请求（如跟踪日志）。返回值丢掉时通知节点停止。
    pub async fn stream(&self, node_id: &str, call: Call) -> Result<CallStream, CallError> {
        let s = self.session(node_id).ok_or(CallError::Offline)?;
        s.stream(call).await
    }

    /// 要求所有在线节点立即重新下发配置。返回节点数。
    pub fn force_apply_all(&self) -> usize {
        let sessions: Vec<Arc<Session>> = self.sessions.lock().values().cloned().collect();
        for s in &sessions {
            s.force.notify_one();
        }
        sessions.len()
    }

    /// 要求一个节点立即重新下发配置。
    pub fn force_apply(&self, node_id: &str) -> bool {
        self.session(node_id).map(|s| s.force.notify_one()).is_some()
    }

    /// 生成配置用的数据。数据有变时重读，否则最多复用 [`SNAPSHOT_MAX_AGE`]。
    pub async fn snapshot(&self, state: &AppState) -> sqlx::Result<Arc<Snapshot>> {
        let mut cached = self.snapshot.lock().await;
        let version = state.changes_version();
        if let Some(c) = cached.as_ref()
            && c.version == version
            && c.at.elapsed() < SNAPSHOT_MAX_AGE
        {
            return Ok(c.snap.clone());
        }
        let snap = Arc::new(Snapshot::load(&state.db, state.config.listen.port()).await?);
        *cached = Some(CachedSnapshot { version, at: Instant::now(), snap: snap.clone() });
        Ok(snap)
    }
}

impl Session {
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    fn register(&self, items: Option<mpsc::Sender<StreamItem>>) -> (u64, oneshot::Receiver<Result<Answer, String>>) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().insert(id, Pending { reply: tx, items });
        (id, rx)
    }

    /// 排队发给节点。队列满时等写出去腾地方，不丢消息（丢了确认节点会一直等）。
    async fn send(&self, msg: &PanelMessage) -> Result<(), CallError> {
        let frame = wire::encode(msg).map_err(|e| CallError::Node(e.to_string()))?;
        tokio::select! {
            r = self.out.send(frame) => r.map_err(|_| CallError::Closed),
            _ = self.stop.cancelled() => Err(CallError::Closed),
        }
    }

    async fn call(&self, call: Call, wait: Duration) -> Result<Answer, CallError> {
        let (id, rx) = self.register(None);
        if let Err(e) = self.send(&PanelMessage::Request(Request { id, call })).await {
            self.pending.lock().remove(&id);
            return Err(e);
        }
        match timeout(wait, rx).await {
            Ok(Ok(Ok(a))) => Ok(a),
            Ok(Ok(Err(e))) => Err(CallError::Node(e)),
            Ok(Err(_)) => Err(CallError::Closed),
            Err(_) => {
                self.pending.lock().remove(&id);
                let _ = self.send(&PanelMessage::Cancel { id }).await;
                Err(CallError::Timeout)
            }
        }
    }

    async fn stream(self: &Arc<Self>, call: Call) -> Result<CallStream, CallError> {
        let (tx, items) = mpsc::channel(1024);
        let (id, done) = self.register(Some(tx));
        if let Err(e) = self.send(&PanelMessage::Request(Request { id, call })).await {
            self.pending.lock().remove(&id);
            return Err(e);
        }
        Ok(CallStream { items, done, id, session: self.clone() })
    }

    fn deliver_reply(&self, reply: Reply) {
        if let Some(p) = self.pending.lock().remove(&reply.id) {
            let _ = p.reply.send(reply.result);
        }
    }

    fn deliver_item(&self, item: Item) {
        let pending = self.pending.lock();
        if let Some(tx) = pending.get(&item.id).and_then(|p| p.items.as_ref()) {
            // 看的人读得慢就丢：不能让一个网页拖住整条连接。
            let _ = tx.try_send(item.item);
        }
    }
}

/// 持续推送的请求。丢掉时让节点停止推送。
pub struct CallStream {
    pub items: mpsc::Receiver<StreamItem>,
    pub done: oneshot::Receiver<Result<Answer, String>>,
    id: u64,
    session: Arc<Session>,
}

impl Drop for CallStream {
    fn drop(&mut self) {
        if self.session.pending.lock().remove(&self.id).is_some() {
            let (session, id) = (self.session.clone(), self.id);
            tokio::spawn(async move {
                let _ = session.send(&PanelMessage::Cancel { id }).await;
            });
        }
    }
}

/// 后台任务：定时把在线人数写库。
pub fn start(state: &AppState, stop: &CancellationToken) {
    let state = state.clone();
    let stop = stop.clone();
    tokio::spawn(async move {
        let mut tick = interval(LIVE_FLUSH_INTERVAL);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = stop.cancelled() => return,
                _ = tick.tick() => {}
            }
            let changes = state.hub.live.lock().changes();
            if let Err(e) = accounting::write_live(&state.db, &changes).await {
                tracing::warn!("写在线人数失败: {e}");
            }
        }
    });
}

/// 交给 [`crate::server::serve`] 的节点连接入口。节点通道没启用时为 `None`。
pub fn handler(state: &AppState) -> Option<crate::server::NodeHandler> {
    let tls = state.hub.tls.get()?.clone();
    let state = state.clone();
    Some(Arc::new(move |tcp, peer| {
        let state = state.clone();
        let tls = tls.clone();
        tokio::spawn(async move {
            if let Err(e) = accept(state, tls, tcp, peer).await {
                tracing::info!(%peer, "节点连接结束: {e}");
            }
        });
    }))
}

async fn accept(state: AppState, tls: Arc<rustls::ServerConfig>, tcp: TcpStream, peer: SocketAddr) -> Result<(), String> {
    let ka = TcpKeepalive::new().with_time(Duration::from_secs(30)).with_interval(Duration::from_secs(10));
    let _ = SockRef::from(&tcp).set_tcp_keepalive(&ka);
    let stream = timeout(HANDSHAKE_TIMEOUT, tokio_rustls::TlsAcceptor::from(tls).accept(tcp))
        .await
        .map_err(|_| "TLS 握手超时".to_string())?
        .map_err(|e| format!("TLS 握手失败: {e}"))?;
    let (node_id, not_after) = {
        let (_, conn) = stream.get_ref();
        if conn.alpn_protocol() != Some(pulse_link::tls::ALPN) {
            return Err("不是节点协议".into());
        }
        let cert = conn.peer_certificates().and_then(|c| c.first()).ok_or("没有客户端证书")?;
        let id = pulse_link::tls::common_name(cert).filter(|s| !s.is_empty()).ok_or("证书没有 CN")?;
        (id, pulse_link::tls::not_after(cert))
    };
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM nodes WHERE id = $1)").bind(&node_id).fetch_one(&state.db).await.map_err(|e| e.to_string())?;
    if !exists {
        return Err(format!("节点 {node_id} 不存在（已删除？）"));
    }

    let (rd, wr) = tokio::io::split(stream);
    let mut reader = FrameReader::new(rd);
    let hello = match timeout(HANDSHAKE_TIMEOUT, reader.read::<NodeMessage>()).await {
        Ok(Ok(Some(NodeMessage::Hello(h)))) => h,
        Ok(Ok(Some(_))) => return Err("第一条消息不是 hello".into()),
        Ok(Ok(None)) => return Err("连接关闭".into()),
        Ok(Err(e)) => return Err(e.to_string()),
        Err(_) => return Err("等 hello 超时".into()),
    };
    if hello.protocol != wire::PROTOCOL {
        return Err(format!("节点 {node_id} 的协议版本 {} 与面板 {} 不一致，先升级", hello.protocol, wire::PROTOCOL));
    }

    let (out, outgoing) = mpsc::channel::<Vec<u8>>(256);
    let session = Arc::new(Session {
        node_id: node_id.clone(),
        revision: AtomicU64::new(hello.revision),
        hello,
        peer,
        connected_at: Utc::now(),
        out,
        pending: Mutex::new(HashMap::new()),
        next_id: AtomicU64::new(0),
        stop: CancellationToken::new(),
        apply: Mutex::new(ApplyStatus::default()),
        force: Notify::new(),
    });
    let _stop = session.stop.clone().drop_guard();
    if let Some(old) = state.hub.sessions.lock().insert(node_id.clone(), session.clone()) {
        old.stop.cancel();
        state.hub.metrics.reconnect_total.fetch_add(1, Ordering::Relaxed);
    }
    tracing::info!(node = %node_id, %peer, version = %session.hello.version, revision = session.revision(), "节点已连上");
    record_peer(&state, &node_id, peer).await;

    tokio::spawn(writer(wr, outgoing, session.stop.clone()));
    tokio::spawn(pusher(state.clone(), session.clone()));
    if let Some(at) = not_after
        && at - Utc::now().timestamp() < RENEW_BEFORE.as_secs() as i64
    {
        tokio::spawn(renew_identity(state.clone(), session.clone()));
    }

    let result = read_loop(&state, &session, &mut reader).await;

    session.stop.cancel();
    {
        let mut sessions = state.hub.sessions.lock();
        if sessions.get(&node_id).is_some_and(|s| Arc::ptr_eq(s, &session)) {
            sessions.remove(&node_id);
            state.hub.live.lock().remove(&node_id);
        }
    }
    // 还在等答复的请求随 `pending` 一起丢弃，调用方会收到“连接断开”。
    session.pending.lock().clear();
    tracing::info!(node = %node_id, "节点已断开");
    result
}

async fn writer(wr: tokio::io::WriteHalf<tokio_rustls::server::TlsStream<TcpStream>>, mut outgoing: mpsc::Receiver<Vec<u8>>, stop: CancellationToken) {
    let mut w = FrameWriter::new(wr);
    let mut ping = interval(wire::PING_INTERVAL);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut nonce = 0u64;
    loop {
        let frame = tokio::select! {
            _ = stop.cancelled() => break,
            f = outgoing.recv() => match f {
                Some(f) => f,
                None => break,
            },
            _ = ping.tick() => {
                nonce += 1;
                match wire::encode(&PanelMessage::Ping { nonce }) {
                    Ok(f) => f,
                    Err(_) => continue,
                }
            }
        };
        if w.write_encoded(&frame).await.is_err() {
            break;
        }
    }
    let _ = w.shutdown().await;
    stop.cancel();
}

async fn read_loop<R: tokio::io::AsyncRead + Unpin>(state: &AppState, session: &Arc<Session>, reader: &mut FrameReader<R>) -> Result<(), String> {
    loop {
        let msg = tokio::select! {
            _ = session.stop.cancelled() => return Ok(()),
            m = timeout(wire::DEAD_AFTER, reader.read::<NodeMessage>()) => m,
        };
        let msg = match msg {
            Err(_) => return Err(format!("{} 秒没有消息", wire::DEAD_AFTER.as_secs())),
            Ok(Err(e)) => return Err(e.to_string()),
            Ok(Ok(None)) => return Ok(()),
            Ok(Ok(Some(m))) => m,
        };
        match msg {
            NodeMessage::Pong { .. } => {}
            NodeMessage::Reply(r) => session.deliver_reply(r),
            NodeMessage::Item(i) => session.deliver_item(i),
            NodeMessage::Usage(report) => on_usage(state, session, report).await,
            NodeMessage::Access(batch) => on_access(state, session, batch).await,
            NodeMessage::Hello(_) => tracing::warn!(node = %session.node_id, "节点重复发 hello，忽略"),
        }
    }
}

/// 记下节点这次连面板用的 IP：落地节点据此信任中转节点转来的连接。变了要重新下发。
/// 新节点还没填公网地址时，先用这个 IP。
async fn record_peer(state: &AppState, node_id: &str, peer: SocketAddr) {
    let ip = peer.ip().to_canonical().to_string();
    match sqlx::query("UPDATE nodes SET address = $2 WHERE id = $1 AND address = ''").bind(node_id).bind(&ip).execute(&state.db).await {
        Ok(r) if r.rows_affected() > 0 => tracing::info!(node = %node_id, %ip, "节点没填公网地址，用它连面板的 IP"),
        Ok(_) => {}
        Err(e) => tracing::warn!(node = %node_id, "填节点公网地址失败: {e}"),
    }
    let r: sqlx::Result<Option<(String,)>> = sqlx::query_as("SELECT ip FROM node_link_peers WHERE node_id = $1").bind(node_id).fetch_optional(&state.db).await;
    let changed = !matches!(&r, Ok(Some((old,))) if *old == ip);
    let w = sqlx::query(
        "INSERT INTO node_link_peers (node_id, ip, seen_at) VALUES ($1, $2, now())
         ON CONFLICT (node_id) DO UPDATE SET ip = EXCLUDED.ip, seen_at = EXCLUDED.seen_at",
    )
    .bind(node_id)
    .bind(&ip)
    .execute(&state.db)
    .await;
    if let Err(e) = w {
        tracing::warn!(node = %node_id, "记录节点来源 IP 失败: {e}");
    } else if changed && r.is_ok() {
        state.nodes_changed();
    }
}

async fn on_usage(state: &AppState, session: &Session, report: UsageReport) {
    let m = &state.hub.metrics;
    m.push_usage_total.fetch_add(1, Ordering::Relaxed);
    state.hub.live.lock().update(&session.node_id, &report);
    let snap = match state.hub.snapshot(state).await {
        Ok(s) => s,
        Err(e) => return tracing::warn!(node = %session.node_id, "读配置数据失败，这份用量下次再记: {e}"),
    };
    let applied = match accounting::apply(&state.db, &snap, &session.node_id, &report, Utc::now()).await {
        Ok(a) => a,
        // 不推进游标：下一份累计值会把这次的增量一起带上
        Err(e) => return tracing::warn!(node = %session.node_id, "用量记账失败: {e}"),
    };
    if applied.newly_limited.is_empty() {
        return;
    }
    for uid in &applied.newly_limited {
        match crate::domain::users::auto_reset_if_limited(&state.db, uid, Utc::now()).await {
            Ok(true) => tracing::info!(user = %uid, "流量用完，已自动重置"),
            Ok(false) => tracing::info!(user = %uid, "流量用完，从节点配置里移除"),
            Err(e) => tracing::warn!(user = %uid, "自动重置失败: {e}"),
        }
    }
    state.nodes_changed();
}

async fn on_access(state: &AppState, session: &Session, batch: AccessBatch) {
    if batch.missed > 0 {
        tracing::warn!(node = %session.node_id, missed = batch.missed, "节点的访问记录缓冲满了，有记录没来得及上报");
    }
    if !batch.records.is_empty() {
        let protocols: HashMap<String, &'static str> = match state.hub.snapshot(state).await {
            Ok(snap) => nodecfg::served_inbounds(&snap, &session.node_id)
                .into_iter()
                .map(|(tag, ib)| (tag, if ib.protocol == "shadowsocks" { "ss2022" } else { "anytls" }))
                .collect(),
            Err(_) => HashMap::new(),
        };
        let mut ok = false;
        for attempt in 0..3 {
            match insert_access(state, &session.node_id, &batch, &protocols).await {
                Ok(()) => {
                    ok = true;
                    break;
                }
                Err(e) => {
                    tracing::warn!(node = %session.node_id, attempt, "访问记录入库失败: {e}");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
        if !ok {
            tracing::warn!(node = %session.node_id, n = batch.records.len(), "放弃这批访问记录");
        }
    }
    let _ = session.send(&PanelMessage::AccessAck { next: batch.next }).await;
}

async fn insert_access(state: &AppState, node_id: &str, batch: &AccessBatch, protocols: &HashMap<String, &'static str>) -> sqlx::Result<()> {
    let n = batch.records.len();
    let (mut users, mut ips, mut ports, mut nets, mut dests, mut remotes, mut outcomes, mut protos, mut inbounds, mut times) = (
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
    );
    for r in &batch.records {
        users.push(r.user.as_str());
        ips.push(r.source.ip().to_canonical().to_string());
        ports.push(r.source.port().to_string());
        let net = match r.network {
            Network::Tcp => "tcp",
            Network::Udp => "udp",
        };
        nets.push(net);
        dests.push(r.destination.as_str());
        remotes.push(r.remote.map(|ip| ip.to_string()).unwrap_or_default());
        let outcome = match &r.outcome {
            Outcome::Ok => "direct",
            Outcome::Blocked => "block",
            Outcome::Failed(_) => "failed",
            Outcome::Rejected(_) => "rejected",
        };
        outcomes.push(outcome);
        protos.push(protocols.get(&r.inbound).copied().unwrap_or(""));
        inbounds.push(r.inbound.as_str());
        times.push(DateTime::<Utc>::from_timestamp_millis(i64::try_from(r.time).unwrap_or(0)).unwrap_or_else(Utc::now));
    }
    sqlx::query(
        "INSERT INTO access_logs (node_id, username, source_ip, source_port, network, destination, remote_ip, outcome, protocol, inbound_tag, created_at)
         SELECT $1, * FROM UNNEST($2::text[], $3::text[], $4::text[], $5::text[], $6::text[], $7::text[], $8::text[], $9::text[], $10::text[], $11::timestamptz[])",
    )
    .bind(node_id)
    .bind(&users)
    .bind(&ips)
    .bind(&ports)
    .bind(&nets)
    .bind(&dests)
    .bind(&remotes)
    .bind(&outcomes)
    .bind(&protos)
    .bind(&inbounds)
    .bind(&times)
    .execute(&state.db)
    .await?;
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Sync {
    /// 定时核对：只看结构（用户、入站、证书等），用户余量的变化不算。
    Recheck,
    /// 数据有变或刚连上：连同余量一起比。
    Changed,
    /// 管理员要求：无条件下发。
    Force,
}

/// 每条连接一个：决定什么时候给节点下发配置。
async fn pusher(state: AppState, session: Arc<Session>) {
    let mut changes = state.subscribe_changes();
    changes.borrow_and_update();
    sync(&state, &session, Sync::Changed).await;
    let mut recheck = interval(RECHECK_INTERVAL);
    recheck.set_missed_tick_behavior(MissedTickBehavior::Delay);
    recheck.reset();
    loop {
        let mode = tokio::select! {
            _ = session.stop.cancelled() => return,
            _ = recheck.tick() => Sync::Recheck,
            _ = session.force.notified() => Sync::Force,
            r = changes.changed() => {
                if r.is_err() {
                    return;
                }
                // 一次操作常连着改好几处，稍等合并成一次下发
                tokio::time::sleep(Duration::from_millis(300)).await;
                changes.borrow_and_update();
                Sync::Changed
            }
        };
        sync(&state, &session, mode).await;
    }
}

async fn sync(state: &AppState, session: &Session, mode: Sync) {
    let id = &session.node_id;
    if let Err(e) = try_sync(state, session, mode).await {
        tracing::warn!(node = %id, "下发配置失败: {e}");
        session.apply.lock().last_error = Some(e);
    }
}

async fn try_sync(state: &AppState, session: &Session, mode: Sync) -> Result<(), String> {
    let id = &session.node_id;
    let snap = state.hub.snapshot(state).await.map_err(|e| format!("读数据: {e}"))?;
    let Some(node) = snap.nodes.iter().find(|n| n.id == *id) else { return Ok(()) };
    if node.disabled {
        return Ok(());
    }
    let Some(mut built) = nodecfg::build(&snap, id, Utc::now()) else { return Ok(()) };
    let structure = built.digest(false);
    let full = built.digest(true);
    let stored: Option<(i64, String)> = sqlx::query_as("SELECT revision, digest FROM node_config_state WHERE node_id = $1")
        .bind(id)
        .fetch_optional(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    let in_sync = |s: &(i64, String)| u64::try_from(s.0).ok() == Some(session.revision());
    let need = match (&stored, mode) {
        (_, Sync::Force) => true,
        (None, _) => true,
        (Some(s), _) if !in_sync(s) => true,
        (Some((_, d)), Sync::Recheck) => d.split('/').next() != Some(structure.as_str()),
        (Some((_, d)), Sync::Changed) => d.split('/').nth(1) != Some(full.as_str()),
    };
    if !need {
        return Ok(());
    }
    let revision: i64 = sqlx::query_scalar("SELECT nextval('node_config_revision_seq')").fetch_one(&state.db).await.map_err(|e| e.to_string())?;
    built.config.revision = revision as u64;
    let answer = session.call(Call::Apply(Box::new(built.config)), APPLY_TIMEOUT).await.map_err(|e| e.to_string())?;
    let Answer::Applied(report) = answer else { return Err(format!("节点答非所问: {answer:?}")) };
    session.revision.store(report.revision, Ordering::Relaxed);
    sqlx::query(
        "INSERT INTO node_config_state (node_id, revision, digest, applied_at) VALUES ($1, $2, $3, now())
         ON CONFLICT (node_id) DO UPDATE SET revision = EXCLUDED.revision, digest = EXCLUDED.digest, applied_at = EXCLUDED.applied_at",
    )
    .bind(id)
    .bind(revision)
    .bind(format!("{structure}/{full}"))
    .execute(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    let mut warnings = built.warnings;
    warnings.extend(report.warnings);
    {
        let mut st = session.apply.lock();
        if st.warnings != warnings {
            for w in &warnings {
                tracing::warn!(node = %id, "{w}");
            }
        }
        *st = ApplyStatus { last_error: None, warnings, applied_at: Some(Utc::now()) };
    }
    tracing::info!(node = %id, revision, ?mode, "配置已下发");
    Ok(())
}

/// 节点证书快到期：让节点生成新私钥和签名请求，签好发回去。下次连接起用新证书。
async fn renew_identity(state: AppState, session: Arc<Session>) {
    let id = session.node_id.clone();
    let Some(ca) = state.hub.ca().cloned() else { return };
    let r: Result<(), String> = async {
        let csr = match session.call(Call::RenewIdentity, Duration::from_secs(30)).await.map_err(|e| e.to_string())? {
            Answer::Csr { csr } => csr,
            other => return Err(format!("节点答非所问: {other:?}")),
        };
        let cert = ca.sign_node_csr(&csr, &id)?;
        session.call(Call::InstallIdentity { chain: cert }, Duration::from_secs(30)).await.map_err(|e| e.to_string())?;
        Ok(())
    }
    .await;
    match r {
        Ok(()) => tracing::info!(node = %id, "节点证书已续期"),
        Err(e) => tracing::warn!(node = %id, "节点证书续期失败（下次连上再试）: {e}"),
    }
}
