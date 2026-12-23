//! 节点数据面。
//!
//! [`Core::apply`] 接收面板的完整配置：先全部校验、绑定新端口，任何一步失败都保持原样；
//! 成功后原子地切换。没变的端口、用户和账号沿用原对象，只有受影响的连接会断开。

mod access;
mod entry;
mod inbound;
mod nic;
pub mod outbound;
pub mod proxy_protocol;
mod relay;
mod sni;
mod state;
mod udp;
mod users;

use std::collections::{HashMap, HashSet};
use std::io;
use std::mem::discriminant;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use arc_swap::ArcSwap;
use bytes::Bytes;
use parking_lot::Mutex;
use pulse_api::config::{self as api, NodeConfig};
use pulse_api::report::{AccessBatch, AccountUsage, LineUsage, ListenerUsage, Usage};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;
use tunnel_proto::anytls::padding::Scheme;
use tunnel_proto::anytls::server::Options as AnytlsOptions;
use tunnel_proto::nyx::ReplayCache as NyxReplayCache;
use tunnel_proto::ss;

use crate::entry::tls::{CertSet, CertStore};

pub use outbound::EgressOptions;

use access::AccessLog;
use entry::http::Upstreams;
use entry::{Action, EntryCtx, Kind, Port, PortSpec, Routes, Upstream};
use inbound::anytls::AnytlsInbound;
use inbound::nyx::NyxInbound;
use inbound::shadowsocks::SsInbound;
use inbound::tsubasa::{TsubasaInbound, TsubasaSpec};
use outbound::Egress;
use relay::LineCounters;
use state::{Inbound, Shared, Tuning};
use users::{Account, Counters, LineLimits, UserState};

#[derive(Clone, Debug)]
pub struct CoreOptions {
    pub egress: EgressOptions,
    pub access_log_capacity: usize,
    /// 配置里没给时的入站连接上限。
    pub max_connections: usize,
    pub max_udp_sessions: usize,
}

impl Default for CoreOptions {
    fn default() -> Self {
        Self { egress: EgressOptions::default(), access_log_capacity: 20_000, max_connections: 32_768, max_udp_sessions: 16_384 }
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct ApplyReport {
    pub revision: u64,
    /// 被跳过的个别用户凭据等，不影响其余配置生效。
    pub warnings: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ApplyError {
    #[error("invalid config: {0}")]
    Invalid(String),
    #[error("cannot listen on port {port}: {source}")]
    Bind { port: u16, source: io::Error },
}

fn invalid(msg: impl Into<String>) -> ApplyError {
    ApplyError::Invalid(msg.into())
}

type PortKey = (Option<IpAddr>, u16);

struct AccountEntry {
    account: Arc<Account>,
    secret: String,
}

struct State {
    revision: u64,
    users: HashMap<String, Arc<UserState>>,
    accounts: HashMap<(String, String), AccountEntry>,
    /// 进程存活期间一直保留，账号删了再加回来也接着累计。
    counters: HashMap<(String, String), Arc<Counters>>,
    lines: HashMap<String, Arc<LineCounters>>,
    ports: HashMap<PortKey, Arc<Port>>,
    connection_limit: usize,
}

/// 一个用户在一条线路上的高速额度，字节。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BurstLevel {
    pub user: String,
    pub inbound: String,
    pub limit: u64,
    /// 剩 0 表示正按用完后的速度限速。
    pub left: u64,
}

pub struct Core {
    ctx: Arc<EntryCtx>,
    certs: Arc<CertStore>,
    state: Mutex<State>,
    root: CancellationToken,
    default_connections: usize,
    started_at: u64,
}

impl Core {
    /// 必须在 tokio 运行时里调用。
    pub fn new(opts: CoreOptions) -> Self {
        let shared = Arc::new(Shared::new(Egress::new(&opts.egress), AccessLog::new(opts.access_log_capacity), opts.max_connections, opts.max_udp_sessions));
        let root = CancellationToken::new();
        let certs = Arc::new(CertStore::default());
        {
            let (shared, stop) = (shared.clone(), root.clone());
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_secs(60));
                loop {
                    tokio::select! {
                        _ = stop.cancelled() => return,
                        _ = tick.tick() => shared.egress.refresh_local_addrs(),
                    }
                }
            });
        }
        let ctx = Arc::new(EntryCtx { shared, tls: TlsAcceptor::from(entry::tls::server_config(certs.clone())), http: Arc::new(Upstreams::new()) });
        Self {
            ctx,
            certs,
            state: Mutex::new(State {
                revision: 0,
                users: HashMap::new(),
                accounts: HashMap::new(),
                counters: HashMap::new(),
                lines: HashMap::new(),
                ports: HashMap::new(),
                connection_limit: opts.max_connections,
            }),
            root,
            default_connections: opts.max_connections,
            started_at: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64),
        }
    }

    pub fn revision(&self) -> u64 {
        self.state.lock().revision
    }

    /// 当前在监听的端口和各自的连接数。
    pub fn listeners(&self) -> Vec<pulse_api::wire::ListenerStatus> {
        let st = self.state.lock();
        let mut out: Vec<_> = st
            .ports
            .iter()
            .filter_map(|(&(_, port), p)| {
                let line = p.spec.load().line.clone();
                let tag = st.lines.iter().find(|(_, l)| Arc::ptr_eq(l, &line))?.0.clone();
                Some(pulse_api::wire::ListenerStatus { tag, port, connections: line.connections.load(Relaxed) })
            })
            .collect();
        out.sort_by_key(|l| l.port);
        out
    }

    /// 当前生效的证书。
    pub fn certificates(&self) -> Vec<pulse_api::wire::CertificateStatus> {
        self.certs.status()
    }

    pub fn apply(&self, cfg: &NodeConfig) -> Result<ApplyReport, ApplyError> {
        let mut warnings = Vec::new();
        let defs = compile_inbounds(&cfg.inbounds)?;
        let creds = compile_users(&cfg.users, &defs, &mut warnings);
        let listeners = compile_listeners(&cfg.listeners, &defs)?;
        let certs = CertSet::compile(&cfg.certificates, &mut warnings);
        check_certificates(&cfg.listeners, &certs, &mut warnings);

        let mut st = self.state.lock();

        // 1. 账号：凭据没变的沿用（倍率变了在下面原地改），变了的新建。这一步不改动任何正在使用的对象。
        let mut users: HashMap<String, Arc<UserState>> = HashMap::new();
        for u in cfg.users.iter().filter(|u| creds.iter().any(|c| c.user == u.name)) {
            let state = st.users.get(&u.name).cloned().unwrap_or_else(|| UserState::new(&u.name, &u.limits));
            users.insert(u.name.clone(), state);
        }
        let mut accounts: HashMap<(String, String), AccountEntry> = HashMap::new();
        for c in &creds {
            let key = (c.user.clone(), c.inbound.clone());
            let def = &defs[c.inbound.as_str()];
            let user = users[&c.user].clone();
            let reuse = st.accounts.get(&key).filter(|e| e.secret == c.secret && Arc::ptr_eq(&e.account.user, &user));
            let account = match reuse {
                Some(e) => e.account.clone(),
                None => {
                    let counters = st.counters.entry(key.clone()).or_default().clone();
                    Account::new(user, c.inbound.as_str().into(), counters, def.weight, def.limits)
                }
            };
            accounts.insert(key, AccountEntry { account, secret: c.secret.clone() });
        }

        // 2. 入站表。
        let old_inbounds = self.ctx.shared.inbounds.load();
        let mut inbounds: HashMap<Arc<str>, Inbound> = HashMap::new();
        for (tag, def) in &defs {
            let tag: Arc<str> = (*tag).into();
            let mine = creds.iter().filter(|c| *c.inbound == *tag);
            let inbound = match &def.kind {
                InboundKind::Anytls(scheme) => {
                    let users = mine.map(|c| (c.anytls_hash(), accounts[&(c.user.clone(), c.inbound.clone())].account.clone())).collect();
                    let opts = AnytlsOptions { padding: scheme.clone(), ..AnytlsOptions::default() };
                    Inbound::Anytls(Arc::new(AnytlsInbound { opts, users }))
                }
                InboundKind::Nyx { header_name } => {
                    let users = mine.map(|c| (c.secret.as_bytes().to_vec(), accounts[&(c.user.clone(), c.inbound.clone())].account.clone())).collect();
                    Inbound::Nyx(Arc::new(NyxInbound { header_name: header_name.clone(), replay: Arc::new(NyxReplayCache::new(5)), users }))
                }
                InboundKind::Shadowsocks { method, key } => {
                    let users = mine.map(|c| (c.ss_key.clone(), accounts[&(c.user.clone(), c.inbound.clone())].account.clone()));
                    let ib = SsInbound::new(*method, key, users).map_err(|e| invalid(format!("inbound {tag}: {e}")))?;
                    Inbound::Shadowsocks(Arc::new(ib))
                }
                InboundKind::Tsubasa(spec) => {
                    let old = match old_inbounds.get(&tag) {
                        Some(Inbound::Tsubasa(old)) => Some(old),
                        _ => None,
                    };
                    // 参数没变就沿用上次派生的配置，免得每次下发都重跑 Argon2id
                    let cfg = match old {
                        Some(o) if o.spec == *spec => o.cfg.clone(),
                        _ => spec.config(),
                    };
                    let old_psks = old.map(|o| &o.user_psks);
                    let mut user_psks = HashMap::new();
                    let mut users = Vec::new();
                    let mut user_accounts = HashMap::new();
                    let mut fallback_account = None;
                    for (idx, c) in mine.enumerate() {
                        let acc = accounts[&(c.user.clone(), c.inbound.clone())].account.clone();
                        if fallback_account.is_none() {
                            fallback_account = Some(acc.clone());
                        }
                        let psk = match old_psks.and_then(|m| m.get(&c.secret)) {
                            Some(cached) => *cached,
                            None => tunnel_proto::tsubasa::crypto::derive_psk(c.secret.as_bytes()),
                        };
                        let uid = (idx as u64) + 1;
                        user_psks.insert(c.secret.clone(), psk);
                        users.push((uid, psk));
                        user_accounts.insert(uid, acc);
                    }
                    Inbound::Tsubasa(Arc::new(TsubasaInbound { spec: spec.clone(), cfg, users, user_psks, accounts: user_accounts, account: fallback_account }))
                }
            };
            inbounds.insert(tag, inbound);
        }

        // 3. 先绑好新端口。失败就整体放弃，旧配置不受影响。
        let mut new_tcp = HashMap::new();
        let mut new_udp = HashMap::new();
        for l in &listeners {
            let existing = st.ports.get(&l.key);
            let is_tsubasa = matches!(l.kind, Kind::Tsubasa { .. });
            if existing.is_none() && !is_tsubasa {
                let s = entry::bind_tcp(l.key.0, l.key.1).map_err(|source| ApplyError::Bind { port: l.key.1, source })?;
                new_tcp.insert(l.key, s);
            }
            let has_udp = existing.is_some_and(|p| p.udp.lock().is_some());
            if matches!(l.kind, Kind::Shadowsocks { .. }) && !has_udp {
                let s = entry::bind_udp(l.key.0, l.key.1).map_err(|source| ApplyError::Bind { port: l.key.1, source })?;
                new_udp.insert(l.key, s);
            }
        }

        // ---- 以下不会失败 ----
        self.certs.replace(certs);
        let shared = &self.ctx.shared;
        for u in &cfg.users {
            if let Some(state) = users.get(&u.name) {
                state.update(&u.limits);
            }
        }
        shared.tuning.store(Arc::new(tuning(&cfg.limits)));
        for ((_, inbound), e) in &accounts {
            let def = &defs[inbound.as_str()];
            if e.account.weight() != def.weight {
                e.account.set_weight(def.weight);
            }
            e.account.set_limits(def.limits);
        }
        shared.inbounds.store(Arc::new(inbounds));
        for (key, old) in &st.accounts {
            if accounts.get(key).is_none_or(|n| !Arc::ptr_eq(&n.account, &old.account)) {
                old.account.retire();
            }
        }
        for (name, old) in &st.users {
            if !users.contains_key(name) {
                old.kick();
            }
        }
        st.users = users;
        st.accounts = accounts;
        self.resize_connections(&mut st, cfg.limits.connections.map_or(self.default_connections, |n| n as usize));

        let mut ports = HashMap::new();
        for l in listeners {
            let line = st.lines.entry(l.tag.to_string()).or_default().clone();
            let is_ss = matches!(l.kind, Kind::Shadowsocks { .. });
            let tsubasa_tag = match &l.kind {
                Kind::Tsubasa { inbound } => Some(inbound.clone()),
                _ => None,
            };
            let port = match st.ports.remove(&l.key) {
                Some(port) => {
                    let old = port.spec.load_full();
                    let generation = if discriminant(&old.kind) == discriminant(&l.kind) {
                        old.generation.clone()
                    } else {
                        old.generation.cancel();
                        port.stop.child_token()
                    };
                    port.spec.store(Arc::new(PortSpec { trusted: l.trusted, forwarders: l.forwarders, kind: l.kind, generation, line }));
                    port
                }
                None => {
                    let stop = self.root.child_token();
                    let generation = stop.child_token();
                    let port = Arc::new(Port {
                        spec: ArcSwap::from_pointee(PortSpec { trusted: l.trusted, forwarders: l.forwarders, kind: l.kind, generation, line }),
                        stop,
                        udp: Mutex::new(None),
                        tsubasa: Mutex::new(None),
                    });
                    if let Some(tcp) = new_tcp.remove(&l.key) {
                        match TcpListener::from_std(tcp) {
                            Ok(listener) => {
                                tokio::spawn(entry::accept_loop(listener, port.clone(), self.ctx.clone()));
                            }
                            Err(e) => tracing::error!("端口 {} 无法交给运行时: {e}", l.key.1),
                        }
                    }
                    port
                }
            };
            if is_ss {
                if let Some(udp) = new_udp.remove(&l.key)
                    && let Err(e) = entry::start_udp(udp, &port, shared)
                {
                    tracing::error!("端口 {} 的 UDP 无法启动: {e}", l.key.1);
                }
                inbound::tsubasa::halt(&port.tsubasa);
            } else if let Some(tag) = tsubasa_tag {
                if let Some(stop) = port.udp.lock().take() {
                    stop.cancel();
                }
                inbound::tsubasa::ensure(&port.tsubasa, &port.stop, l.key.0, l.key.1, tag, shared);
            } else {
                if let Some(stop) = port.udp.lock().take() {
                    stop.cancel();
                }
                inbound::tsubasa::halt(&port.tsubasa);
            }
            ports.insert(l.key, port);
        }
        for (_, port) in st.ports.drain() {
            port.stop.cancel();
        }
        st.ports = ports;
        st.revision = cfg.revision;
        Ok(ApplyReport { revision: cfg.revision, warnings })
    }

    fn resize_connections(&self, st: &mut State, want: usize) {
        let sem = &self.ctx.shared.connections;
        if want > st.connection_limit {
            sem.add_permits(want - st.connection_limit);
            st.connection_limit = want;
        } else if want < st.connection_limit {
            // 正在用的名额收不回来，等它们释放后下次再收。
            st.connection_limit -= sem.forget_permits(st.connection_limit - want);
        }
    }

    /// 设了高速额度的入站上，每个用户此刻的额度。余量只在内存里，节点重启后是满的。
    pub fn bursts(&self) -> Vec<BurstLevel> {
        let st = self.state.lock();
        let mut out: Vec<_> = st
            .accounts
            .iter()
            .filter_map(|((user, inbound), e)| {
                let (limit, left) = e.account.burst()?;
                Some(BurstLevel { user: user.clone(), inbound: inbound.clone(), limit, left })
            })
            .collect();
        out.sort_by(|a, b| (&a.inbound, &a.user).cmp(&(&b.inbound, &b.user)));
        out
    }

    pub fn usage(&self) -> Usage {
        // 先把所有在用连接的网卡计数读到截止此刻。
        self.ctx.shared.nic.sample_all();
        let st = self.state.lock();
        let accounts = st
            .counters
            .iter()
            .map(|((user, inbound), c)| AccountUsage {
                user: user.clone(),
                inbound: inbound.clone(),
                up: c.up.load(Relaxed),
                down: c.down.load(Relaxed),
                connections: c.connections.load(Relaxed),
                sources: c.sources.lock().keys().copied().collect(),
                nic: c.nic.load(),
            })
            .collect();
        let listeners = st
            .lines
            .iter()
            .map(|(tag, c)| ListenerUsage { tag: tag.clone(), up: c.up.load(Relaxed), down: c.down.load(Relaxed), connections: c.connections.load(Relaxed) })
            .collect();
        let shared = &self.ctx.shared;
        Usage {
            started_at: self.started_at,
            revision: st.revision,
            accounts,
            listeners,
            connections: st.connection_limit.saturating_sub(shared.connections.available_permits()) as u64,
            dropped_access_records: shared.access.dropped(),
            nic_measured: nic::MEASURED,
            lines: shared.nic.lines().into_iter().map(|(tag, nic)| LineUsage { tag, nic }).collect(),
            other_nic: shared.nic.other.load(),
        }
    }

    /// 断开这些用户当前的连接，返回其中确实有连接的用户。
    pub fn kick(&self, names: &[String]) -> Vec<String> {
        let st = self.state.lock();
        names.iter().filter(|n| st.users.get(*n).is_some_and(|u| u.kick())).cloned().collect()
    }

    pub fn access_records(&self, from: u64, max: usize) -> AccessBatch {
        self.ctx.shared.access.read(from, max)
    }

    /// 关闭所有端口和连接。
    pub fn shutdown(&self) {
        self.root.cancel();
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        self.root.cancel();
    }
}

fn tuning(l: &api::NodeLimits) -> Tuning {
    let mut t = Tuning::default();
    if let Some(s) = l.idle_timeout.filter(|s| *s > 0) {
        t.idle = Duration::from_secs(s as u64);
    }
    if let Some(n) = l.udp_sessions_per_user.filter(|n| *n > 0) {
        t.udp_sessions_per_user = n;
    }
    t
}

enum InboundKind {
    Anytls(Scheme),
    Nyx { header_name: String },
    Shadowsocks { method: ss::Method, key: String },
    Tsubasa(TsubasaSpec),
}

struct InboundDef {
    kind: InboundKind,
    weight: f64,
    /// 每用户的限速和高速额度。
    limits: LineLimits,
}

fn compile_inbounds(list: &[api::Inbound]) -> Result<HashMap<&str, InboundDef>, ApplyError> {
    let mut defs = HashMap::new();
    for ib in list {
        if ib.tag.is_empty() {
            return Err(invalid("inbound without tag"));
        }
        if !ib.weight.is_finite() || ib.weight < 0.0 {
            return Err(invalid(format!("inbound {}: bad weight", ib.tag)));
        }
        let kind = match &ib.protocol {
            api::Protocol::Anytls { padding } => match padding {
                None => InboundKind::Anytls(Scheme::default()),
                Some(p) => InboundKind::Anytls(Scheme::new(p).ok_or_else(|| invalid(format!("inbound {}: bad padding", ib.tag)))?),
            },
            api::Protocol::Nyx { header_name } => {
                InboundKind::Nyx { header_name: header_name.as_deref().filter(|s| !s.is_empty()).unwrap_or("X-Request-Id").to_string() }
            }
            api::Protocol::Shadowsocks { method, key } => {
                let m = ss::method(method).map_err(|e| invalid(format!("inbound {}: {e}", ib.tag)))?;
                if ss::key(m, key).is_err() {
                    return Err(invalid(format!("inbound {}: server key must be base64 of {} bytes", ib.tag, m.key_len())));
                }
                InboundKind::Shadowsocks { method: m, key: key.clone() }
            }
            api::Protocol::Tsubasa { key, fec, harq, obfs, pq, site } => {
                if key.is_empty() {
                    return Err(invalid(format!("inbound {}: tsubasa key cannot be empty", ib.tag)));
                }
                InboundKind::Tsubasa(TsubasaSpec { key: key.clone(), fec: *fec, harq: *harq, obfs: *obfs, pq: *pq, site: site.clone() })
            }
        };
        let limits =
            LineLimits { speed: ib.user_speed.unwrap_or(0), burst: ib.user_burst.map(|b| (b.bytes, b.rate)).filter(|&(bytes, rate)| bytes > 0 && rate > 0) };
        if defs.insert(ib.tag.as_str(), InboundDef { kind, weight: ib.weight, limits }).is_some() {
            return Err(invalid(format!("duplicate inbound {}", ib.tag)));
        }
    }
    Ok(defs)
}

struct Cred {
    user: String,
    inbound: String,
    secret: String,
    ss_key: Bytes,
}

impl Cred {
    fn anytls_hash(&self) -> [u8; 32] {
        tunnel_proto::anytls::password_hash(&self.secret)
    }
    /// 同一入站内用来区分用户的值。
    fn identity(&self) -> Vec<u8> {
        if self.ss_key.is_empty() { self.anytls_hash().to_vec() } else { self.ss_key.to_vec() }
    }
}

/// 个别用户的问题只跳过该用户的凭据并记下警告，不影响其他用户。
fn compile_users(list: &[api::User], defs: &HashMap<&str, InboundDef>, warnings: &mut Vec<String>) -> Vec<Cred> {
    let mut names = HashSet::new();
    let mut creds = Vec::new();
    for u in list {
        if u.name.is_empty() || !names.insert(u.name.as_str()) {
            warnings.push(format!("user {:?} skipped: empty or duplicate name", u.name));
            continue;
        }
        let mut seen = HashSet::new();
        for a in &u.access {
            let Some(def) = defs.get(a.inbound.as_str()) else {
                warnings.push(format!("user {}: unknown inbound {}", u.name, a.inbound));
                continue;
            };
            if !seen.insert(a.inbound.as_str()) {
                warnings.push(format!("user {}: inbound {} listed twice", u.name, a.inbound));
                continue;
            }
            let ss_key = match &def.kind {
                InboundKind::Anytls(_) | InboundKind::Nyx { .. } if a.secret.is_empty() => {
                    warnings.push(format!("user {}: empty password on {}", u.name, a.inbound));
                    continue;
                }
                InboundKind::Anytls(_) | InboundKind::Nyx { .. } | InboundKind::Tsubasa(_) => Bytes::new(),
                InboundKind::Shadowsocks { method, .. } => match ss::key(*method, &a.secret).ok() {
                    Some(k) => k,
                    None => {
                        warnings.push(format!("user {}: bad key on {}", u.name, a.inbound));
                        continue;
                    }
                },
            };
            creds.push(Cred { user: u.name.clone(), inbound: a.inbound.clone(), secret: a.secret.clone(), ss_key });
        }
    }
    // 同一入站里两个用户凭据相同时无法区分是谁，两个都不放行。
    let mut count: HashMap<(String, Vec<u8>), u32> = HashMap::new();
    for c in &creds {
        *count.entry((c.inbound.clone(), c.identity())).or_default() += 1;
    }
    creds.retain(|c| {
        let dup = count[&(c.inbound.clone(), c.identity())] > 1;
        if dup {
            warnings.push(format!("user {}: credential on {} is shared with another user", c.user, c.inbound));
        }
        !dup
    });
    creds
}

struct ListenerDef {
    key: PortKey,
    tag: Arc<str>,
    trusted: Vec<ipnet::IpNet>,
    forwarders: Vec<ipnet::IpNet>,
    kind: Kind,
}

fn compile_listeners(list: &[api::Listener], defs: &HashMap<&str, InboundDef>) -> Result<Vec<ListenerDef>, ApplyError> {
    let mut tags = HashSet::new();
    let mut out: Vec<ListenerDef> = Vec::new();
    for l in list {
        if l.tag.is_empty() || !tags.insert(l.tag.as_str()) {
            return Err(invalid(format!("listener {:?}: empty or duplicate tag", l.tag)));
        }
        if l.port == 0 {
            return Err(invalid(format!("listener {}: port 0", l.tag)));
        }
        let key = (l.bind, l.port);
        if out.iter().any(|o| o.key.1 == l.port && (o.key.0.is_none() || l.bind.is_none() || o.key.0 == l.bind)) {
            return Err(invalid(format!("listener {}: port {} used twice", l.tag, l.port)));
        }
        let anytls = |tag: &str| match defs.get(tag) {
            Some(InboundDef { kind: InboundKind::Anytls(_), .. }) => Ok(Arc::<str>::from(tag)),
            _ => Err(invalid(format!("listener {}: {tag} is not an anytls inbound", l.tag))),
        };
        let nyx = |tag: &str| match defs.get(tag) {
            Some(InboundDef { kind: InboundKind::Nyx { .. }, .. }) => Ok(Arc::<str>::from(tag)),
            _ => Err(invalid(format!("listener {}: {tag} is not a nyx inbound", l.tag))),
        };
        let kind = match &l.kind {
            api::ListenerKind::Tls { routes, default } => {
                let mut r = compile_routes(routes, &anytls, &nyx, &l.tag)?;
                r.default = default.as_ref().map(|a| compile_action(a, &anytls, &nyx, &l.tag)).transpose()?;
                Kind::Tls(r)
            }
            api::ListenerKind::Shadowsocks { inbound, relayed } => match defs.get(inbound.as_str()) {
                Some(InboundDef { kind: InboundKind::Shadowsocks { .. }, .. }) => {
                    if !relayed.is_empty() && l.trusted_proxies.is_empty() {
                        return Err(invalid(format!("listener {}: relayed routes need trusted_proxies", l.tag)));
                    }
                    let relayed = (!relayed.is_empty()).then(|| compile_routes(relayed, &anytls, &nyx, &l.tag)).transpose()?;
                    Kind::Shadowsocks { inbound: inbound.as_str().into(), relayed }
                }
                _ => return Err(invalid(format!("listener {}: {inbound} is not a shadowsocks inbound", l.tag))),
            },
            api::ListenerKind::Tsubasa { inbound } => match defs.get(inbound.as_str()) {
                Some(InboundDef { kind: InboundKind::Tsubasa(_), .. }) => Kind::Tsubasa { inbound: inbound.as_str().into() },
                _ => return Err(invalid(format!("listener {}: {inbound} is not a tsubasa inbound", l.tag))),
            },
            api::ListenerKind::Forward(up) => Kind::Forward(compile_upstream(up, &l.tag)?),
        };
        out.push(ListenerDef { key, tag: l.tag.as_str().into(), trusted: l.trusted_proxies.clone(), forwarders: l.forwarders.clone(), kind });
    }
    Ok(out)
}

fn compile_routes(
    routes: &[api::Route],
    anytls: &impl Fn(&str) -> Result<Arc<str>, ApplyError>,
    nyx: &impl Fn(&str) -> Result<Arc<str>, ApplyError>,
    listener: &str,
) -> Result<Routes, ApplyError> {
    let mut r = Routes::default();
    for route in routes {
        let action = compile_action(&route.action, anytls, nyx, listener)?;
        if route.sni.is_empty() {
            return Err(invalid(format!("listener {listener}: route without sni")));
        }
        for pattern in &route.sni {
            let p = pattern.trim().trim_end_matches('.').to_ascii_lowercase();
            let (map, name) = match p.strip_prefix("*.") {
                Some(rest) => (&mut r.wildcard, rest.to_string()),
                None => (&mut r.exact, p.clone()),
            };
            if name.is_empty() || name.contains('*') || name.contains(char::is_whitespace) {
                return Err(invalid(format!("listener {listener}: bad sni {pattern:?}")));
            }
            if map.insert(name, action.clone()).is_some() {
                return Err(invalid(format!("listener {listener}: sni {pattern} routed twice")));
            }
        }
    }
    Ok(r)
}

/// 终止 TLS 的路由没有对应证书时，握手会失败；提醒但不拒绝整份配置（证书可能还在申请中）。
fn check_certificates(list: &[api::Listener], certs: &CertSet, warnings: &mut Vec<String>) {
    for l in list {
        let routes = match &l.kind {
            api::ListenerKind::Tls { routes, .. } | api::ListenerKind::Shadowsocks { relayed: routes, .. } => routes,
            api::ListenerKind::Tsubasa { .. } | api::ListenerKind::Forward(_) => continue,
        };
        for r in routes.iter().filter(|r| !matches!(r.action, api::Action::Passthrough(_))) {
            for sni in &r.sni {
                let p = sni.trim().trim_end_matches('.').to_ascii_lowercase();
                if !certs.covers(&p) {
                    warnings.push(format!("listener {}: no certificate for {sni}, TLS handshakes will fail", l.tag));
                }
            }
        }
    }
}

fn compile_action(
    a: &api::Action,
    anytls: &impl Fn(&str) -> Result<Arc<str>, ApplyError>,
    nyx: &impl Fn(&str) -> Result<Arc<str>, ApplyError>,
    listener: &str,
) -> Result<Action, ApplyError> {
    Ok(match a {
        api::Action::Anytls { inbound } => Action::Anytls(anytls(inbound)?),
        api::Action::Nyx { inbound } => Action::Nyx(nyx(inbound)?),
        api::Action::Passthrough(up) => Action::Passthrough(compile_upstream(up, listener)?),
        api::Action::Http { upstream } => {
            check_host_port(upstream, listener)?;
            Action::Http(upstream.as_str().into())
        }
    })
}

fn compile_upstream(up: &api::Upstream, listener: &str) -> Result<Upstream, ApplyError> {
    check_host_port(&up.upstream, listener)?;
    Ok(Upstream { addr: up.upstream.as_str().into(), proxy_protocol: up.proxy_protocol, line: up.line.as_deref().map(Into::into) })
}

fn check_host_port(s: &str, listener: &str) -> Result<(), ApplyError> {
    let ok =
        s.parse::<SocketAddr>().is_ok() || s.rsplit_once(':').is_some_and(|(h, p)| !h.is_empty() && !h.contains(':') && p.parse::<u16>().is_ok_and(|p| p > 0));
    if ok { Ok(()) } else { Err(invalid(format!("listener {listener}: bad upstream {s:?}"))) }
}
