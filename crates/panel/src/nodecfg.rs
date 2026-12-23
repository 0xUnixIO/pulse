//! 由库里的节点、入站、接入地址、用户生成每个节点的完整配置。
//!
//! - AnyTLS：节点的 TLS 入口（默认 443）按接入地址的 SNI 终止 TLS。
//! - Shadowsocks：入站端口直接收客户端。
//! - 中转：AnyTLS 入站的 `relay_to` 指向落地节点。中转节点按 SNI 原样转给落地的接收端口
//!   （落地端口最小的 Shadowsocks 入站，同一端口照常给直连用户用）并带 PROXY 头；
//!   落地在这个端口上终止 TLS，用中转入站的用户和倍率认证计费。落地只信任中转节点的地址发来的 PROXY 头。
//! - 面板域名、额外反代：节点终止 TLS 后转给本机 HTTP 服务。
//!
//! 构建是纯函数，输入是一份 [`Snapshot`]，便于测试；一份快照可以给所有节点用。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::net::IpAddr;

use base64::Engine;
use chrono::{DateTime, Utc};
use pulse_api::config::{
    Access, Action, Burst, Certificate, Inbound as ApiInbound, Listener, ListenerKind, NodeConfig, NodeLimits, Protocol, Route, Upstream, User as ApiUser,
    UserLimits,
};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::model::inbound::{PROTOCOL_ANYTLS, PROTOCOL_NYX, PROTOCOL_SHADOWSOCKS, PROTOCOL_TSUBASA};
use crate::model::{Host, Inbound, Node, User, UserInbound};
use crate::subscription::ss_user_key;

/// 默认的 Shadowsocks 加密方式；不是 2022 系列的一律按它处理（与 Go 相同）。
const DEFAULT_SS_METHOD: &str = "2022-blake3-aes-128-gcm";
/// TLS 入口监听器的标签。
pub const ENTRY_TAG: &str = "entry";

/// 生成配置所需的全部数据。
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub nodes: Vec<Node>,
    pub inbounds: Vec<Inbound>,
    pub hosts: Vec<Host>,
    pub accesses: Vec<UserInbound>,
    pub users: HashMap<String, User>,
    /// 域名 → 证书。
    pub certs: HashMap<String, Certificate>,
    /// 节点最近一次连面板时的来源 IP，用来信任中转节点。
    pub link_peers: HashMap<String, IpAddr>,
    /// 面板自己的 HTTP 端口：面板域名反代到节点本机的这个端口（面板与节点同机时）。
    pub panel_port: u16,
}

impl Snapshot {
    pub async fn load(db: &PgPool, panel_port: u16) -> sqlx::Result<Self> {
        let certs = sqlx::query_as::<_, (String, String, String)>("SELECT name, chain, key FROM tls_certificates WHERE not_after > now()")
            .fetch_all(db)
            .await?
            .into_iter()
            .map(|(name, chain, key)| (name.clone(), Certificate { names: vec![name], chain, key }))
            .collect();
        let link_peers = sqlx::query_as::<_, (String, String)>("SELECT node_id, ip FROM node_link_peers")
            .fetch_all(db)
            .await?
            .into_iter()
            .filter_map(|(id, ip)| Some((id, ip.parse().ok()?)))
            .collect();
        Ok(Self {
            nodes: Node::list(db).await?,
            inbounds: Inbound::list(db).await?,
            hosts: Host::list(db).await?,
            accesses: UserInbound::select(db, "TRUE ORDER BY id", &[]).await?,
            users: User::list(db).await?.into_iter().map(|u| (u.id.clone(), u)).collect(),
            certs,
            link_peers,
            panel_port,
        })
    }

    fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    /// 入站的 SNI 列表（去重，保持接入地址的顺序）。
    fn server_names(&self, inbound_id: &str) -> Vec<String> {
        let mut seen = HashSet::new();
        self.hosts
            .iter()
            .filter(|h| h.inbound_id == inbound_id)
            .map(|h| h.server_name().trim().trim_end_matches('.').to_ascii_lowercase())
            .filter(|n| !n.is_empty() && seen.insert(n.clone()))
            .collect()
    }

    /// 中转入站的落地：落地节点（启用、不是自己）和它接收中转的入站。
    fn relay_landing(&self, ib: &Inbound) -> Option<(&Inbound, &Node)> {
        let node = self.node(ib.relay_to()?).filter(|n| !n.disabled && n.id != ib.node_id)?;
        Some((self.relay_receiver(&node.id)?, node))
    }

    /// 节点接收中转的入站：端口最小的 Shadowsocks 入站。同一个端口上，来自中转节点、带 PROXY 头的
    /// 连接按 TLS 解开，其余照常按 Shadowsocks 处理，所以不用另开端口（家宽落地也不用改端口映射）。
    pub fn relay_receiver(&self, node_id: &str) -> Option<&Inbound> {
        self.inbounds.iter().filter(|i| i.node_id == node_id && i.protocol == PROTOCOL_SHADOWSOCKS && i.port > 0).min_by_key(|i| (i.port, &i.id))
    }

    /// 节点用来认证中转的来源地址：填写的公网 IP 和它连面板时的来源 IP。
    fn node_ips(&self, node: &Node) -> BTreeSet<IpAddr> {
        let mut out = BTreeSet::new();
        if let Some(ip) = node.public_host().and_then(|h| h.parse().ok()) {
            out.insert(ip);
        }
        if let Some(ip) = self.link_peers.get(&node.id) {
            out.insert(*ip);
        }
        out
    }
}

/// 入站在节点配置里的标签，用量和访问记录按它归属。保存入站时一定会填上。
pub fn inbound_tag(ib: &Inbound) -> String {
    ib.tag.clone()
}

/// 入站的计费权重，就是线路倍率：网卡实测字节（上传 + 下载）乘它。倍率没填（≤0）按 1。
pub fn inbound_weight(ib: &Inbound) -> f64 {
    if ib.traffic_rate > 0.0 { ib.traffic_rate } else { 1.0 }
}

/// 线路的每用户限速换成节点用的字节每秒（1 Mbps = 125000 字节每秒）。
fn user_speed(ib: &Inbound) -> Option<u64> {
    ib.user_speed_mbps.filter(|&m| m > 0).map(|m| m as u64 * 125_000)
}

/// 线路的每用户高速额度换成节点用的字节（1 MiB = 1048576 字节，与面板显示的 GB 一致）和字节每秒。
fn user_burst(ib: &Inbound) -> Option<Burst> {
    match (ib.user_burst_mb, ib.user_burst_mbps) {
        (Some(mb), Some(mbps)) if mb > 0 && mbps > 0 => Some(Burst { bytes: mb as u64 * 1_048_576, rate: mbps as u64 * 125_000 }),
        _ => None,
    }
}

/// 节点配置里出现的每个入站标签对应库里的哪个入站（含落地上代为认证的中转入站）。
/// 用量入账按它找倍率。
pub fn served_inbounds<'a>(snap: &'a Snapshot, node_id: &str) -> HashMap<String, &'a Inbound> {
    let mut out = HashMap::new();
    for ib in snap.inbounds.iter().filter(|i| i.node_id == node_id) {
        if ib.protocol == PROTOCOL_ANYTLS && snap.relay_landing(ib).is_some() {
            continue; // 在落地上认证
        }
        out.insert(inbound_tag(ib), ib);
    }
    for ib in &snap.inbounds {
        if ib.protocol == PROTOCOL_ANYTLS
            && let Some((target, _)) = snap.relay_landing(ib)
            && target.node_id == node_id
        {
            out.entry(relayed_tag(snap, ib, node_id)).or_insert(ib);
        }
    }
    out
}

/// 本节点上的中转线路：线路标签 → (线路倍率, 落地节点 id)。
/// 线路标签与落地上这些用户的账号入站标签相同（见 [`relayed_tag`]）。
pub fn relay_lines(snap: &Snapshot, node_id: &str) -> HashMap<String, (f64, String)> {
    snap.inbounds
        .iter()
        .filter(|ib| ib.node_id == node_id && ib.protocol == PROTOCOL_ANYTLS)
        .filter_map(|ib| {
            let (target, _) = snap.relay_landing(ib)?;
            let rate = if ib.traffic_rate > 0.0 { ib.traffic_rate } else { 1.0 };
            Some((relayed_tag(snap, ib, &target.node_id), (rate, target.node_id.clone())))
        })
        .collect()
}

/// 中转入站在落地节点上的标签：和落地自己的入站重名时加上入站 id 区分。
/// 入站的外部转发出口。面板保存时已校验，这里跳过不认识的写法并提示。
fn forwarders(ib: &Inbound, tag: &str, warnings: &mut Vec<String>) -> Vec<ipnet::IpNet> {
    ib.forwarders
        .iter()
        .filter_map(|s| match s.parse() {
            Ok(n) => Some(n),
            Err(_) => {
                warnings.push(format!("入站 {tag}: 转发出口 {s} 无效，已跳过"));
                None
            }
        })
        .collect()
}

fn relayed_tag(snap: &Snapshot, relay: &Inbound, landing_node: &str) -> String {
    let tag = inbound_tag(relay);
    let clash = snap.inbounds.iter().any(|i| i.node_id == landing_node && inbound_tag(i) == tag);
    if clash { format!("{tag}@{}", relay.id) } else { tag }
}

/// 生成结果。
#[derive(Clone, Debug, PartialEq)]
pub struct Built {
    pub config: NodeConfig,
    /// 需要人看的问题（如入站配置有误被跳过、证书还没申请到）。
    pub warnings: Vec<String>,
    /// 这个节点需要终止 TLS 的域名，证书任务据此申请。
    pub tls_names: BTreeSet<String>,
}

impl Built {
    /// 配置内容摘要：不含版本号；`with_budgets` 为假时也不含用户余量（余量随用量一直在变）。
    pub fn digest(&self, with_budgets: bool) -> String {
        let mut c = self.config.clone();
        c.revision = 0;
        if !with_budgets {
            for u in &mut c.users {
                u.limits.budget = None;
            }
        }
        let json = serde_json::to_vec(&c).expect("配置总能编成 JSON");
        hex::encode(Sha256::digest(json))
    }
}

/// 给节点生成配置。节点不存在时返回 `None`。
pub fn build(snap: &Snapshot, node_id: &str, now: DateTime<Utc>) -> Option<Built> {
    let node = snap.node(node_id)?;
    let mut b = Builder {
        snap,
        node,
        now,
        listeners: vec![],
        inbounds: vec![],
        users: BTreeMap::new(),
        entry_routes: vec![],
        routed: HashSet::new(),
        ports: HashSet::new(),
        warnings: vec![],
        tls_names: BTreeSet::new(),
    };
    b.run();
    Some(b.finish())
}

struct Builder<'a> {
    snap: &'a Snapshot,
    node: &'a Node,
    now: DateTime<Utc>,
    listeners: Vec<Listener>,
    inbounds: Vec<ApiInbound>,
    /// 用户名 → 该用户在本节点的凭据。
    users: BTreeMap<String, (i64, Vec<Access>)>,
    entry_routes: Vec<Route>,
    routed: HashSet<String>,
    ports: HashSet<u16>,
    warnings: Vec<String>,
    tls_names: BTreeSet<String>,
}

impl<'a> Builder<'a> {
    fn run(&mut self) {
        let snap = self.snap;
        let entry_port = self.node.entry_port();
        self.ports.insert(entry_port);
        let mut own: Vec<&Inbound> = snap.inbounds.iter().filter(|i| i.node_id == self.node.id).collect();
        own.sort_by(|a, b| (a.port, &a.tag, &a.id).cmp(&(b.port, &b.tag, &b.id)));
        for ib in own {
            let tag = inbound_tag(ib);
            match ib.protocol.as_str() {
                PROTOCOL_ANYTLS => match snap.relay_landing(ib) {
                    Some((target, landing)) => self.relay_out(ib, &tag, target, landing),
                    None if ib.relay_to().is_some() => {
                        self.warnings.push(format!("入站 {tag}: 落地节点已停用，或落地上没有能接收中转的 Shadowsocks 入站，已跳过"));
                    }
                    None => self.anytls(ib, &tag),
                },
                PROTOCOL_NYX => self.nyx(ib, &tag),
                PROTOCOL_SHADOWSOCKS => self.shadowsocks(ib, &tag),
                PROTOCOL_TSUBASA => self.tsubasa(ib, &tag),
                other => self.warnings.push(format!("入站 {tag}: 不支持的协议 {other}，已跳过")),
            }
        }
        self.http_routes();
        if !self.entry_routes.is_empty() {
            self.listeners.insert(
                0,
                Listener {
                    tag: ENTRY_TAG.into(),
                    port: entry_port,
                    bind: None,
                    trusted_proxies: vec![],
                    forwarders: vec![],
                    kind: ListenerKind::Tls { routes: std::mem::take(&mut self.entry_routes), default: None },
                },
            );
        }
    }

    /// 能用这个入站的（有效）用户。
    fn users_of(&self, ib: &Inbound) -> Vec<&'a User> {
        let mut seen = HashSet::new();
        self.snap
            .accesses
            .iter()
            .filter(|a| a.inbound_id == ib.id)
            .filter_map(|a| self.snap.users.get(&a.user_id))
            .filter(|u| u.enabled_at(self.now) && !u.secret.is_empty() && seen.insert(u.id.as_str()))
            .collect()
    }

    fn add_users(&mut self, ib_tag: &str, users: &[&User], secret: impl Fn(&User) -> String) {
        for u in users {
            let remaining = if u.traffic_limit > 0 { u.traffic_limit - (u.upload_bytes + u.download_bytes) } else { -1 };
            let entry = self.users.entry(u.username.clone()).or_insert((remaining, vec![]));
            entry.1.push(Access { inbound: ib_tag.to_string(), secret: secret(u) });
        }
    }

    /// 把 SNI 路由加进一组路由；已被占用的 SNI 跳过并提醒。
    fn push_route(&mut self, ib_tag: &str, names: Vec<String>, action: Action, terminate: bool, to_entry: bool) -> Option<Route> {
        let mut sni = vec![];
        for n in names {
            if !self.routed.insert(n.clone()) {
                self.warnings.push(format!("入站 {ib_tag}: 域名 {n} 已被别的入站使用，已跳过"));
                continue;
            }
            if terminate {
                if !self.snap.certs.contains_key(&n) {
                    self.warnings.push(format!("域名 {n} 的证书还没申请到，TLS 握手会失败"));
                }
                self.tls_names.insert(n.clone());
            }
            sni.push(n);
        }
        if sni.is_empty() {
            return None;
        }
        let route = Route { sni, action };
        if to_entry {
            self.entry_routes.push(route);
            None
        } else {
            Some(route)
        }
    }

    fn anytls(&mut self, ib: &Inbound, tag: &str) {
        let names = self.snap.server_names(&ib.id);
        if names.is_empty() {
            self.warnings.push(format!("入站 {tag}: 没有接入地址，客户端连不上"));
        }
        // 客户端连的是接入地址的端口，节点只在 TLS 入口端口上收 AnyTLS：两者不同多半是填错了
        let entry = self.node.entry_port();
        for h in self.snap.hosts.iter().filter(|h| h.inbound_id == ib.id && h.port > 0 && h.port != i32::from(entry)) {
            self.warnings
                .push(format!("入站 {tag}: 接入地址 {}:{} 的端口与节点 TLS 入口端口 {entry} 不同，除非中间有端口映射，客户端会连不上", h.address, h.port));
        }
        let users = self.users_of(ib);
        self.inbounds.push(ApiInbound {
            tag: tag.into(),
            protocol: Protocol::Anytls { padding: None },
            weight: inbound_weight(ib),
            user_speed: user_speed(ib),
            user_burst: user_burst(ib),
        });
        self.add_users(tag, &users, |u| u.secret.clone());
        self.push_route(tag, names, Action::Anytls { inbound: tag.into() }, true, true);
    }

    fn nyx(&mut self, ib: &Inbound, tag: &str) {
        let names = self.snap.server_names(&ib.id);
        if names.is_empty() {
            self.warnings.push(format!("入站 {tag}: 没有接入地址，客户端连不上"));
        }
        let users = self.users_of(ib);
        self.inbounds.push(ApiInbound {
            tag: tag.into(),
            protocol: Protocol::Nyx { header_name: None },
            weight: inbound_weight(ib),
            user_speed: user_speed(ib),
            user_burst: user_burst(ib),
        });
        self.add_users(tag, &users, |u| u.secret.clone());
        self.push_route(tag, names, Action::Nyx { inbound: tag.into() }, true, true);
    }

    fn tsubasa(&mut self, ib: &Inbound, tag: &str) {
        let Ok(port) = u16::try_from(ib.port) else {
            self.warnings.push(format!("入站 {tag}: 端口 {} 无效，已跳过", ib.port));
            return;
        };
        if ib.password.is_empty() {
            self.warnings.push(format!("入站 {tag}: 服务端共享密码为空，已跳过"));
            return;
        }
        if !self.ports.insert(port) {
            self.warnings.push(format!("入站 {tag}: 端口 {port} 已被占用，已跳过"));
            return;
        }
        let users = self.users_of(ib);
        self.inbounds.push(ApiInbound {
            tag: tag.into(),
            protocol: Protocol::Tsubasa {
                key: ib.password.clone(),
                fec: true,
                harq: true,
                obfs: false,
                pq: true,
                site: (!ib.site.is_empty()).then(|| format!("{}:443", ib.site)),
            },
            weight: inbound_weight(ib),
            user_speed: user_speed(ib),
            user_burst: user_burst(ib),
        });
        self.add_users(tag, &users, |u| u.secret.clone());
        self.listeners.push(Listener {
            tag: tag.into(),
            port,
            bind: None,
            trusted_proxies: Vec::new(),
            forwarders: Vec::new(),
            kind: ListenerKind::Tsubasa { inbound: tag.into() },
        });
    }

    /// 本节点是中转：按 SNI 原样转给落地接收中转的端口，带 PROXY 头。
    fn relay_out(&mut self, ib: &Inbound, tag: &str, target: &Inbound, landing: &Node) {
        let Some(host) = landing.public_host() else {
            self.warnings.push(format!("入站 {tag}: 落地节点 {} 没有公网地址，已跳过", landing.name));
            return;
        };
        let host = if host.contains(':') { format!("[{host}]") } else { host };
        // 线路标签与落地上这些用户的账号入站标签相同，面板据此把中转这一跳的网卡字节分摊给用户。
        let line = relayed_tag(self.snap, ib, &landing.id);
        let upstream = Upstream { upstream: format!("{host}:{}", target.port), proxy_protocol: true, line: Some(line) };
        self.push_route(tag, self.snap.server_names(&ib.id), Action::Passthrough(upstream), false, true);
    }

    fn shadowsocks(&mut self, ib: &Inbound, tag: &str) {
        let Ok(port) = u16::try_from(ib.port) else {
            self.warnings.push(format!("入站 {tag}: 端口 {} 无效，已跳过", ib.port));
            return;
        };
        let method = if ib.method.starts_with("2022-") { ib.method.as_str() } else { DEFAULT_SS_METHOD };
        let key_len = if method.contains("256") || method.contains("chacha20") { 32 } else { 16 };
        let key_ok = base64::engine::general_purpose::STANDARD.decode(&ib.password).is_ok_and(|k| k.len() == key_len);
        if !key_ok {
            self.warnings.push(format!("入站 {tag}: 服务端密钥不是 {key_len} 字节的 base64，已跳过"));
            return;
        }
        if !self.ports.insert(port) {
            self.warnings.push(format!("入站 {tag}: 端口 {port} 已被占用，已跳过"));
            return;
        }
        let users = self.users_of(ib);
        self.inbounds.push(ApiInbound {
            tag: tag.into(),
            protocol: Protocol::Shadowsocks { method: method.into(), key: ib.password.clone() },
            weight: inbound_weight(ib),
            user_speed: user_speed(ib),
            user_burst: user_burst(ib),
        });
        self.add_users(tag, &users, |u| ss_user_key(method, &u.secret));

        // 本节点是落地、这个端口负责接收中转时：在这里终止转来的 TLS。
        let snap = self.snap;
        let mut relayed = vec![];
        let mut trusted = BTreeSet::new();
        let receiver = snap.relay_receiver(&self.node.id).is_some_and(|r| r.id == ib.id);
        for relay in snap.inbounds.iter().filter(|r| receiver && r.protocol == PROTOCOL_ANYTLS && r.relay_to() == Some(self.node.id.as_str())) {
            let Some(relay_node) = snap.node(&relay.node_id).filter(|n| !n.disabled && n.id != self.node.id) else {
                continue;
            };
            let ips = snap.node_ips(relay_node);
            if ips.is_empty() {
                self.warnings.push(format!("中转入站 {}: 节点 {} 没有可信的地址，已跳过", inbound_tag(relay), relay_node.name));
                continue;
            }
            let rtag = relayed_tag(snap, relay, &self.node.id);
            let users = self.users_of(relay);
            self.inbounds.push(ApiInbound {
                tag: rtag.clone(),
                protocol: Protocol::Anytls { padding: None },
                weight: inbound_weight(relay),
                user_speed: user_speed(relay),
                user_burst: user_burst(relay),
            });
            self.add_users(&rtag, &users, |u| u.secret.clone());
            if let Some(r) = self.push_route(&rtag, snap.server_names(&relay.id), Action::Anytls { inbound: rtag.clone() }, true, false) {
                relayed.push(r);
                trusted.extend(ips);
            }
        }
        self.listeners.push(Listener {
            tag: tag.into(),
            port,
            bind: None,
            trusted_proxies: trusted.into_iter().map(ipnet::IpNet::from).collect(),
            forwarders: forwarders(ib, tag, &mut self.warnings),
            kind: ListenerKind::Shadowsocks { inbound: tag.into(), relayed },
        });
    }

    /// 面板域名、额外反代：终止 TLS 后转给本机的 HTTP 服务。
    fn http_routes(&mut self) {
        let node = self.node;
        if self.snap.panel_port > 0 {
            let names: Vec<String> = split_domains(&node.panel_domain);
            let upstream = format!("127.0.0.1:{}", self.snap.panel_port);
            self.push_route("面板域名", names, Action::Http { upstream }, true, true);
        }
        for line in node.extra_proxies.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            // "域名 主机:端口"，或旧写法 "域名:端口"（转到本机）
            let parsed = match line.split_once(char::is_whitespace) {
                Some((d, up)) => Some((d.trim(), up.trim().to_string())),
                None => line.rsplit_once(':').map(|(d, p)| (d.trim(), format!("127.0.0.1:{}", p.trim()))),
            };
            match parsed {
                Some((domain, upstream)) if !domain.is_empty() && !upstream.is_empty() => {
                    let name = domain.trim_end_matches('.').to_ascii_lowercase();
                    self.push_route("额外反代", vec![name], Action::Http { upstream }, true, true);
                }
                _ => self.warnings.push(format!("额外反代 {line:?} 格式不对，应为 \"域名 主机:端口\"")),
            }
        }
    }

    fn finish(self) -> Built {
        let users = self
            .users
            .into_iter()
            .map(|(name, (remaining, access))| ApiUser {
                name,
                limits: UserLimits { budget: (remaining >= 0).then_some(remaining as u64), ..Default::default() },
                access,
            })
            .collect();
        let mut certificates: Vec<Certificate> = self.tls_names.iter().filter_map(|n| self.snap.certs.get(n).cloned()).collect();
        certificates.sort_by(|a, b| a.names.cmp(&b.names));
        Built {
            config: NodeConfig { revision: 0, listeners: self.listeners, inbounds: self.inbounds, users, limits: NodeLimits::default(), certificates },
            warnings: self.warnings,
            tls_names: self.tls_names,
        }
    }
}

/// 面板域名可以用逗号或换行分隔多个。
fn split_domains(s: &str) -> Vec<String> {
    s.split([',', '\n']).map(|d| d.trim().trim_end_matches('.').to_ascii_lowercase()).filter(|d| !d.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, address: &str) -> Node {
        Node { id: id.into(), name: id.into(), address: address.into(), ..Default::default() }
    }

    fn inbound(id: &str, node: &str, protocol: &str, port: i32, rate: f64) -> Inbound {
        Inbound {
            id: id.into(),
            node_id: node.into(),
            protocol: protocol.into(),
            tag: format!("{protocol}-{port}"),
            port,
            traffic_rate: rate,
            method: if protocol == "shadowsocks" { "2022-blake3-aes-128-gcm".into() } else { String::new() },
            password: if protocol == "shadowsocks" { "AQEBAQEBAQEBAQEBAQEBAQ==".into() } else { String::new() },
            ..Default::default()
        }
    }

    fn host(id: &str, inbound: &str, address: &str, port: i32) -> Host {
        Host { id: id.into(), inbound_id: inbound.into(), address: address.into(), port, ..Default::default() }
    }

    fn user(id: &str, limit: i64, used: i64) -> User {
        User {
            id: id.into(),
            username: id.into(),
            status: "active".into(),
            secret: format!("secret-{id}"),
            traffic_limit: limit,
            upload_bytes: used,
            ..Default::default()
        }
    }

    fn access(user: &str, inbound: &str) -> UserInbound {
        UserInbound { id: format!("{user}-{inbound}"), user_id: user.into(), inbound_id: inbound.into(), ..Default::default() }
    }

    fn cert(name: &str) -> (String, Certificate) {
        (name.into(), Certificate { names: vec![name.into()], chain: "c".into(), key: "k".into() })
    }

    /// 仿线上：DMIT 有直连 AnyTLS 和一个中转到 AT&T 的 AnyTLS，还带面板域名。
    fn topology() -> Snapshot {
        let mut dmit = node("dmit", "198.51.100.10");
        dmit.panel_domain = "a.example.com, b.example.com".into();
        dmit.extra_proxies = "w.example.com 127.0.0.1:2211\n# 注释\nold.example.com:8088".into();
        let mut relay = inbound("relay", "dmit", "anytls", 54238, 2.0);
        relay.relay_to = Some("att".into());
        Snapshot {
            nodes: vec![dmit, node("att", "203.0.113.20")],
            inbounds: vec![
                inbound("direct", "dmit", "anytls", 49778, 1.0),
                relay,
                Inbound { forwarders: vec!["198.51.100.7/32".into(), "bad".into()], ..inbound("ss-att", "att", "shadowsocks", 23941, 1.0) },
            ],
            hosts: vec![
                host("h1", "direct", "lax.example.com", 443),
                host("h2", "relay", "att.example.com", 443),
                host("h3", "ss-att", "ss.example.com", 23941),
            ],
            accesses: vec![access("alice", "direct"), access("alice", "relay"), access("bob", "ss-att"), access("bob", "relay"), access("gone", "direct")],
            users: [user("alice", 1000, 400), user("bob", 0, 0), User { status: "disabled".into(), ..user("gone", 0, 0) }]
                .into_iter()
                .map(|u| (u.id.clone(), u))
                .collect(),
            certs: [cert("lax.example.com"), cert("att.example.com"), cert("a.example.com")].into_iter().collect(),
            link_peers: [("dmit".to_string(), "198.51.100.11".parse().unwrap())].into_iter().collect(),
            panel_port: 58712,
        }
    }

    #[test]
    fn relay_node_passes_tls_through_and_landing_terminates_it() {
        let snap = topology();
        let now = Utc::now();
        let dmit = build(&snap, "dmit", now).unwrap();
        let ListenerKind::Tls { routes, .. } = &dmit.config.listeners[0].kind else { panic!("入口应在最前") };
        assert_eq!(dmit.config.listeners[0].port, 443);
        let find = |name: &str| routes.iter().find(|r| r.sni.iter().any(|s| s == name)).map(|r| r.action.clone());
        assert_eq!(find("lax.example.com"), Some(Action::Anytls { inbound: "anytls-49778".into() }));
        assert_eq!(
            find("att.example.com"),
            Some(Action::Passthrough(Upstream { upstream: "203.0.113.20:23941".into(), proxy_protocol: true, line: Some("anytls-54238".into()) }))
        );
        assert_eq!(find("a.example.com"), Some(Action::Http { upstream: "127.0.0.1:58712".into() }));
        assert_eq!(find("w.example.com"), Some(Action::Http { upstream: "127.0.0.1:2211".into() }));
        assert_eq!(find("old.example.com"), Some(Action::Http { upstream: "127.0.0.1:8088".into() }));
        // 中转节点上没有中转入站的用户，停用的用户也不在
        assert_eq!(dmit.config.inbounds.len(), 1);
        let names: Vec<_> = dmit.config.users.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(names, ["alice"]);
        assert_eq!(dmit.config.users[0].limits.budget, Some(600));
        // 只有已申请到的证书随配置下发；中转的域名不在中转节点上终止
        let certs: Vec<_> = dmit.config.certificates.iter().map(|c| c.names[0].as_str()).collect();
        assert_eq!(certs, ["a.example.com", "lax.example.com"]);
        assert!(!dmit.tls_names.contains("att.example.com"));
        assert!(dmit.warnings.iter().any(|w| w.contains("b.example.com")));

        let att = build(&snap, "att", now).unwrap();
        assert_eq!(att.config.listeners.len(), 1, "落地没有 TLS 入口");
        let l = &att.config.listeners[0];
        assert_eq!(l.port, 23941);
        let trusted: Vec<String> = l.trusted_proxies.iter().map(ToString::to_string).collect();
        assert_eq!(trusted, ["198.51.100.10/32", "198.51.100.11/32"]);
        // 外部转发的出口单独下发，不混进中转（带头转来的是 SS，不是 TLS）
        let forwarders: Vec<String> = l.forwarders.iter().map(ToString::to_string).collect();
        assert_eq!(forwarders, ["198.51.100.7/32"]);
        assert!(att.warnings.iter().any(|w| w.contains("转发出口 bad 无效")), "{:?}", att.warnings);
        let ListenerKind::Shadowsocks { inbound, relayed } = &l.kind else { panic!() };
        assert_eq!(inbound, "shadowsocks-23941");
        assert_eq!(relayed, &vec![Route { sni: vec!["att.example.com".into()], action: Action::Anytls { inbound: "anytls-54238".into() } }]);
        // 中转入站的用户在落地认证，凭据是用户密码；Shadowsocks 用户用派生的 PSK
        let users: BTreeMap<_, _> = att.config.users.iter().map(|u| (u.name.as_str(), &u.access)).collect();
        assert_eq!(users["alice"], &vec![Access { inbound: "anytls-54238".into(), secret: "secret-alice".into() }]);
        assert_eq!(users["bob"].len(), 2);
        assert_eq!(users["bob"][0].secret, ss_user_key("2022-blake3-aes-128-gcm", "secret-bob"));
        let relayed_ib = att.config.inbounds.iter().find(|i| i.tag == "anytls-54238").unwrap();
        assert!((relayed_ib.weight - 2.0).abs() < 1e-9, "权重就是线路倍率");
        assert!(att.tls_names.contains("att.example.com"));

        let served = served_inbounds(&snap, "att");
        assert_eq!(served["anytls-54238"].id, "relay");
        assert!(!served_inbounds(&snap, "dmit").contains_key("anytls-54238"));
    }

    #[test]
    fn line_speed_limits_go_where_users_are_authenticated() {
        let mut snap = topology();
        for ib in &mut snap.inbounds {
            ib.user_speed_mbps = match ib.id.as_str() {
                "direct" => Some(5),
                "relay" => Some(8),
                _ => None,
            };
            if ib.id == "relay" {
                (ib.user_burst_mb, ib.user_burst_mbps) = (Some(2048), Some(3));
            }
        }
        let now = Utc::now();
        let speed = |b: &Built, tag: &str| b.config.inbounds.iter().find(|i| i.tag == tag).map(|i| i.user_speed);
        // 直连线路在本节点限；中转线路不在中转节点上（那里不认用户），由落地按这条线路限
        let dmit = build(&snap, "dmit", now).unwrap();
        assert_eq!(speed(&dmit, "anytls-49778"), Some(Some(5 * 125_000)));
        assert_eq!(speed(&dmit, "anytls-54238"), None);
        let att = build(&snap, "att", now).unwrap();
        assert_eq!(speed(&att, "anytls-54238"), Some(Some(8 * 125_000)));
        assert_eq!(speed(&att, "shadowsocks-23941"), Some(None));
        // 高速额度同样由落地执行：2048 MiB、用完后 3 Mbps
        let burst = |b: &Built, tag: &str| b.config.inbounds.iter().find(|i| i.tag == tag).and_then(|i| i.user_burst);
        assert_eq!(burst(&att, "anytls-54238"), Some(Burst { bytes: 2048 * 1_048_576, rate: 3 * 125_000 }));
        assert_eq!(burst(&dmit, "anytls-49778"), None);
        // 改限速会让配置摘要变化，节点会收到新配置
        let before = build(&snap, "att", now).unwrap().config;
        snap.inbounds.iter_mut().find(|i| i.id == "relay").unwrap().user_speed_mbps = None;
        assert_ne!(build(&snap, "att", now).unwrap().config, before);
    }

    #[test]
    fn landing_receives_relays_on_its_lowest_shadowsocks_port() {
        let mut snap = topology();
        snap.inbounds.push(inbound("ss-att-2", "att", "shadowsocks", 30000, 1.0));
        snap.inbounds.push(inbound("ss-att-0", "att", "shadowsocks", 20000, 1.0));
        let dmit = build(&snap, "dmit", Utc::now()).unwrap();
        let ListenerKind::Tls { routes, .. } = &dmit.config.listeners[0].kind else { panic!() };
        let to_att = routes.iter().find(|r| r.sni.iter().any(|s| s == "att.example.com")).unwrap();
        assert!(matches!(&to_att.action, Action::Passthrough(u) if u.upstream == "203.0.113.20:20000"));
        let att = build(&snap, "att", Utc::now()).unwrap();
        let relayed: Vec<_> = att
            .config
            .listeners
            .iter()
            .filter_map(|l| match &l.kind {
                ListenerKind::Shadowsocks { relayed, .. } if !relayed.is_empty() => Some(l.port),
                _ => None,
            })
            .collect();
        assert_eq!(relayed, [20000], "只有接收中转的那个端口认中转来的连接");

        // 落地上没有 Shadowsocks 入站、或落地停用了：中转跳过并提醒
        snap.inbounds.retain(|i| i.node_id != "att" || i.protocol != "shadowsocks");
        let dmit = build(&snap, "dmit", Utc::now()).unwrap();
        assert!(dmit.warnings.iter().any(|w| w.contains("没有能接收中转")), "{:?}", dmit.warnings);
        let mut snap = topology();
        snap.nodes[1].disabled = true;
        let dmit = build(&snap, "dmit", Utc::now()).unwrap();
        assert!(dmit.warnings.iter().any(|w| w.contains("落地节点已停用")), "{:?}", dmit.warnings);
    }

    #[test]
    fn digest_ignores_revision_and_optionally_budgets() {
        let mut snap = topology();
        let now = Utc::now();
        let a = build(&snap, "dmit", now).unwrap();
        snap.users.get_mut("alice").unwrap().upload_bytes = 500;
        let b = build(&snap, "dmit", now).unwrap();
        assert_eq!(a.digest(false), b.digest(false));
        assert_ne!(a.digest(true), b.digest(true));
        snap.users.get_mut("alice").unwrap().status = "disabled".into();
        let c = build(&snap, "dmit", now).unwrap();
        assert_ne!(a.digest(false), c.digest(false));
    }

    #[test]
    fn anytls_address_on_another_port_than_the_entry_is_flagged() {
        let mut snap = topology();
        assert!(!build(&snap, "dmit", Utc::now()).unwrap().warnings.iter().any(|w| w.contains("TLS 入口端口")));
        // 灰度部署时出过：接入地址填 28443，节点入口仍是默认 443
        snap.hosts[0].port = 28443;
        let dmit = build(&snap, "dmit", Utc::now()).unwrap();
        assert!(dmit.warnings.iter().any(|w| w.contains("lax.example.com:28443") && w.contains("TLS 入口端口 443")), "{:?}", dmit.warnings);
        snap.nodes[0].https_port = 28443;
        let dmit = build(&snap, "dmit", Utc::now()).unwrap();
        assert_eq!(dmit.config.listeners[0].port, 28443);
        assert!(!dmit.warnings.iter().any(|w| w.contains("TLS 入口端口")));
    }

    #[test]
    fn bad_inbounds_are_skipped_with_a_warning() {
        let mut snap = topology();
        snap.inbounds[2].password = "short".into();
        let mut other = inbound("other", "att", "shadowsocks", 23942, 1.0);
        other.tag = "a-other".into();
        let mut clash = inbound("clash", "att", "shadowsocks", 23942, 1.0);
        clash.tag = "b-clash".into();
        snap.inbounds.extend([other, clash, inbound("vless", "att", "vless", 1, 1.0)]);
        let att = build(&snap, "att", Utc::now()).unwrap();
        let tags: Vec<_> = att.config.listeners.iter().map(|l| l.tag.as_str()).collect();
        assert_eq!(tags, ["a-other"]);
        for w in ["base64", "端口 23942 已被占用", "不支持的协议 vless"] {
            assert!(att.warnings.iter().any(|x| x.contains(w)), "缺少提醒 {w}: {:?}", att.warnings);
        }
    }
}
