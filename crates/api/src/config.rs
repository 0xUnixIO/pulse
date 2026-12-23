//! 面板下发给节点的配置。
//!
//! 节点总是拿到一份完整配置并整体替换：校验不通过或端口绑定失败时继续用上一份，
//! 只有受影响的连接会被断开。未知字段一律忽略，新面板给旧节点下发时不会出错。

use std::net::IpAddr;

use ipnet::IpNet;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NodeConfig {
    /// 面板生成配置时的版本号，只增不减，用于对账和日志。
    pub revision: u64,
    #[serde(default)]
    pub listeners: Vec<Listener>,
    #[serde(default)]
    pub inbounds: Vec<Inbound>,
    #[serde(default)]
    pub users: Vec<User>,
    #[serde(default)]
    pub limits: NodeLimits,
    /// TLS 入口用的证书，由面板统一申请和续期。节点按 SNI 选用，换证书不断开已有连接。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub certificates: Vec<Certificate>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Certificate {
    /// 证书覆盖的域名，可含 `*.example.com`。
    pub names: Vec<String>,
    /// PEM 证书链，叶子证书在前。
    pub chain: String,
    /// PEM 私钥。
    pub key: String,
}

impl std::fmt::Debug for Certificate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Certificate").field("names", &self.names).finish_non_exhaustive()
    }
}

/// 一个监听端口。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Listener {
    /// 在配置内唯一，用量和日志按它汇总。
    pub tag: String,
    pub port: u16,
    /// 缺省同时监听所有 IPv4 和 IPv6 地址。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bind: Option<IpAddr>,
    /// 只有这些来源的连接可以带 PROXY protocol v2 头，用来告知真实客户端地址。
    /// 通常是本线路的中转节点；Shadowsocks 端口上，它们带头转来的是 TLS（见 `relayed`）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trusted_proxies: Vec<IpNet>,
    /// 外部端口转发（不是本系统的中转）的出口地址。它们在 TCP 连接和每个 UDP 包开头带 PROXY v2 头
    /// 告知真实客户端地址，头后面仍是本端口自己的协议。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forwarders: Vec<IpNet>,
    #[serde(flatten)]
    pub kind: ListenerKind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ListenerKind {
    /// TLS 入口，按 SNI 分流。
    Tls {
        routes: Vec<Route>,
        /// 没有 SNI 或 SNI 不匹配时的处理；缺省直接断开。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<Action>,
    },
    /// Shadowsocks 2022，同一端口收 TCP 和 UDP。
    Shadowsocks {
        inbound: String,
        /// 中转节点原样转来的 TLS（客户端连中转节点的 AnyTLS），按 SNI 分流。
        /// 只对带 PROXY 头的可信来源（`trusted_proxies`）生效，这样中转不必占用落地的新端口。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        relayed: Vec<Route>,
    },
    /// Tsubasa 自适应抗丢包 UDP 隧道。
    Tsubasa { inbound: String },
    /// 整个端口原样转发，用于中转线路。
    Forward(Upstream),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Route {
    /// 精确域名，或 `*.example.com` 匹配任意一级子域名。
    pub sni: Vec<String>,
    #[serde(flatten)]
    pub action: Action,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    /// 终止 TLS，按 AnyTLS 认证；认证失败时像普通网站一样回应。
    Anytls { inbound: String },
    /// 终止 TLS，按 Nyx 认证（绑定 TLS Exporter）；认证失败时回落普通网站。
    Nyx { inbound: String },
    /// 不解密，原样转给上游。
    Passthrough(Upstream),
    /// 终止 TLS，反向代理到 HTTP 上游，支持 WebSocket。
    Http { upstream: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Upstream {
    /// `host:port`。
    pub upstream: String,
    /// 在转发的数据前写 PROXY protocol v2 头，把客户端地址交给上游。
    #[serde(default)]
    pub proxy_protocol: bool,
    /// 这条转发服务的中转入站标签。中转认不出用户，网卡上的字节按线路上报，
    /// 面板再按落地上各用户在这个标签下的流量分摊。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
}

/// 一组用户和它们的凭据。用量按 `用户名@tag` 上报，与旧节点相同。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Inbound {
    pub tag: String,
    #[serde(flatten)]
    pub protocol: Protocol,
    /// 计算用户余量时每字节的权重，即线路倍率：用户连接的网卡实测字节（上传 + 下载）乘它，与面板计费一致。
    #[serde(default = "one")]
    pub weight: f64,
    /// 每个用户在这个入站上的速度上限，上行、下行各自，字节每秒（代理数据）。缺省不限。
    /// 与用户自己的限速（[`UserLimits::speed`]）同时生效。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_speed: Option<u64>,
    /// 高速额度：每个用户在这个入站上能全速用掉多少，用完后限速，不用时回补。缺省不启用。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_burst: Option<Burst>,
}

/// 高速额度（令牌桶）。上行、下行合计扣同一桶（代理数据）；桶空了速度就是 `rate`，桶按 `rate` 持续回补，最多 `bytes`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Burst {
    /// 桶的容量，字节。
    pub bytes: u64,
    /// 用完后的速度，也是回补速度，字节每秒。
    pub rate: u64,
}

fn one() -> f64 {
    1.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "protocol", rename_all = "snake_case")]
pub enum Protocol {
    Anytls {
        /// 填充方案原文；缺省用节点内置方案。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        padding: Option<String>,
    },
    Nyx {
        /// HTTP 握手伪装头名；缺省为 `X-Request-Id`。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        header_name: Option<String>,
    },
    Shadowsocks {
        /// 如 `2022-blake3-aes-128-gcm`。
        method: String,
        /// 服务端 PSK，base64。
        key: String,
    },
    Tsubasa {
        /// 服务端共享密码。
        key: String,
        #[serde(default = "default_true")]
        fec: bool,
        #[serde(default = "default_true")]
        harq: bool,
        #[serde(default)]
        obfs: bool,
        #[serde(default = "default_true")]
        pq: bool,
        /// 认不出的 QUIC 来客转给这个网站，`域名:端口`；缺省不理会。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        site: Option<String>,
    },
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct User {
    /// 面板里的用户名。
    pub name: String,
    #[serde(default)]
    pub limits: UserLimits,
    pub access: Vec<Access>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Access {
    pub inbound: String,
    /// AnyTLS 是密码原文；Shadowsocks 是用户 PSK，base64。
    pub secret: String,
}

/// 按用户计算，跨该节点上的所有入站。缺省不限。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserLimits {
    /// 上行、下行各自的速度上限，字节每秒。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<u64>,
    /// 同时在用的代理连接数上限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connections: Option<u32>,
    /// 同时在用的来源 IP 数上限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub devices: Option<u32>,
    /// 剩余可用量：网卡实测字节（上传 + 下载）乘入站权重后累计。用完立即断开，直到面板下发新的值。
    /// 面板每次按最新用量重算；值不变时节点不重新计数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<u64>,
}

/// 节点整体的保护限制。缺省值由节点按机器内存决定。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeLimits {
    /// 同时处理的入站连接上限，超出的新连接直接关闭。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connections: Option<u32>,
    /// 连接双向都没有数据多久后断开，秒。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_timeout: Option<u32>,
    /// 每个用户同时存在的 UDP 会话上限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub udp_sessions_per_user: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_shape_is_stable() {
        let cfg = NodeConfig {
            revision: 7,
            listeners: vec![
                Listener {
                    tag: "entry".into(),
                    port: 443,
                    bind: None,
                    trusted_proxies: vec!["203.0.113.7/32".parse().unwrap()],
                    forwarders: vec![],
                    kind: ListenerKind::Tls {
                        routes: vec![
                            Route { sni: vec!["a.example.com".into()], action: Action::Anytls { inbound: "anytls-443".into() } },
                            Route {
                                sni: vec!["*.relay.example.com".into()],
                                action: Action::Passthrough(Upstream { upstream: "198.51.100.1:8443".into(), proxy_protocol: true, line: None }),
                            },
                        ],
                        default: None,
                    },
                },
                Listener {
                    tag: "line-1".into(),
                    port: 54238,
                    bind: None,
                    trusted_proxies: vec![],
                    forwarders: vec![],
                    kind: ListenerKind::Forward(Upstream { upstream: "198.51.100.1:8443".into(), proxy_protocol: true, line: None }),
                },
            ],
            inbounds: vec![Inbound {
                tag: "ss-1".into(),
                protocol: Protocol::Shadowsocks { method: "2022-blake3-aes-128-gcm".into(), key: "k".into() },
                weight: 2.0,
                user_speed: Some(1 << 20),
                user_burst: Some(Burst { bytes: 2_000_000_000, rate: 375_000 }),
            }],
            users: vec![User {
                name: "alice".into(),
                limits: UserLimits { speed: Some(1 << 20), ..Default::default() },
                access: vec![Access { inbound: "ss-1".into(), secret: "s".into() }],
            }],
            limits: NodeLimits::default(),
            certificates: vec![Certificate { names: vec!["a.example.com".into()], chain: "c".into(), key: "KEY-MATERIAL".into() }],
        };
        assert!(!format!("{cfg:?}").contains("KEY-MATERIAL"), "私钥不能出现在调试输出里");
        let json = serde_json::to_value(&cfg).unwrap();
        assert_eq!(json["listeners"][0]["kind"], "tls");
        assert_eq!(json["listeners"][0]["routes"][0]["action"], "anytls");
        assert_eq!(json["listeners"][0]["routes"][1]["upstream"], "198.51.100.1:8443");
        assert_eq!(json["listeners"][1]["kind"], "forward");
        assert_eq!(json["listeners"][1]["proxy_protocol"], true);
        assert_eq!(json["inbounds"][0]["protocol"], "shadowsocks");
        assert_eq!(json["inbounds"][0]["user_burst"]["rate"], 375_000);
        let back: NodeConfig = serde_json::from_value(json).unwrap();
        assert_eq!(back, cfg);
    }

    #[test]
    fn unknown_fields_and_missing_optionals_are_fine() {
        let cfg: NodeConfig = serde_json::from_str(
            r#"{"revision":1,"future":true,
                "inbounds":[{"tag":"a","protocol":"anytls","extra":1}],
                "users":[{"name":"u","access":[{"inbound":"a","secret":"p"}]}]}"#,
        )
        .unwrap();
        assert_eq!(cfg.inbounds[0].weight, 1.0);
        assert_eq!(cfg.inbounds[0].user_burst, None);
        assert_eq!(cfg.users[0].limits, UserLimits::default());
    }
}
