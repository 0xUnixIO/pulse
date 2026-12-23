//! 入站（节点上的一个服务）和接入地址（订阅里的一条线路）。

use serde::{Deserialize, Serialize};
use sqlx::PgExecutor;

pub const PROTOCOL_ANYTLS: &str = "anytls";
pub const PROTOCOL_NYX: &str = "nyx";
pub const PROTOCOL_SHADOWSOCKS: &str = "shadowsocks";
pub const PROTOCOL_TSUBASA: &str = "tsubasa";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, sqlx::FromRow)]
pub struct Inbound {
    pub id: String,
    pub node_id: String,
    pub protocol: String,
    pub tag: String,
    /// Shadowsocks 监听的端口。AnyTLS 走节点的 TLS 入口（按域名分流），没有自己的端口，为 0。
    pub port: i32,
    /// 中转：落地节点的 id。中转节点不解密，把客户端的 TLS 原样转过去，由落地认证用户并出站。
    #[serde(default)]
    pub relay_to: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub method: String,
    /// Shadowsocks 2022 的服务端 PSK。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub password: String,
    /// 线路倍率，影响用户计费流量。
    pub traffic_rate: f64,
    /// 每个用户在这条线路上的限速（上行、下行各自），Mbps；None 不限。中转线路由落地执行。
    #[serde(default)]
    pub user_speed_mbps: Option<i32>,
    /// 每个用户在这条线路上的高速额度，MiB（上行 + 下行）：用完后限为 `user_burst_mbps`，不用时按它回补。
    /// 两个都是 None 表示不启用。中转线路由落地执行。
    #[serde(default)]
    pub user_burst_mb: Option<i32>,
    #[serde(default)]
    pub user_burst_mbps: Option<i32>,
    /// 外部端口转发（如 zf）的出口，CIDR。它们带 PROXY v2 头（TCP 和 UDP）告知用户真实地址。只用于 Shadowsocks。
    #[serde(default)]
    pub forwarders: Vec<String>,
    /// 伪装网站的域名：客户端装成浏览器用 QUIC 访问它，节点把认不出的来客转给它。空表示不伪装。只用于 Tsubasa。
    #[serde(default)]
    pub site: String,
}

pub const INBOUND_COLUMNS: &str = "id, node_id, COALESCE(protocol, '') AS protocol, COALESCE(tag, '') AS tag, \
    COALESCE(port, 0)::int4 AS port, relay_to, \
    COALESCE(method, '') AS method, COALESCE(password, '') AS password, COALESCE(traffic_rate, 1.0) AS traffic_rate, user_speed_mbps, \
    user_burst_mb, user_burst_mbps, forwarders, site";

impl Inbound {
    pub async fn select(db: impl PgExecutor<'_>, where_sql: &'static str, binds: &[&str]) -> sqlx::Result<Vec<Self>> {
        let sql = format!("SELECT {INBOUND_COLUMNS} FROM inbounds WHERE {where_sql}");
        let mut q = sqlx::query_as::<_, Self>(sqlx::AssertSqlSafe(sql));
        for b in binds {
            q = q.bind(*b);
        }
        q.fetch_all(db).await
    }

    pub async fn get(db: impl PgExecutor<'_>, id: &str) -> sqlx::Result<Option<Self>> {
        Ok(Self::select(db, "id = $1", &[id]).await?.into_iter().next())
    }

    pub async fn list(db: impl PgExecutor<'_>) -> sqlx::Result<Vec<Self>> {
        Self::select(db, "TRUE ORDER BY node_id, port, id", &[]).await
    }

    /// 中转入站指向的落地节点 id。
    pub fn relay_to(&self) -> Option<&str> {
        self.relay_to.as_deref().filter(|s| !s.is_empty())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, sqlx::FromRow)]
pub struct Host {
    pub id: String,
    pub inbound_id: String,
    pub remark: String,
    /// 客户端连接的地址（域名或 IP）。
    pub address: String,
    #[serde(default, skip_serializing_if = "crate::model::is_zero_i32")]
    pub port: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sni: String,
    #[serde(default, skip_serializing_if = "crate::model::is_false")]
    pub allow_insecure: bool,
    /// 国家或地区的标识，如 US。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub country: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub region: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub network: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub entry: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tags: String,
}

pub const HOST_COLUMNS: &str = "id, inbound_id, COALESCE(remark, '') AS remark, COALESCE(address, '') AS address, \
    COALESCE(port, 0)::int4 AS port, \
    COALESCE(sni, '') AS sni, allow_insecure, COALESCE(country, '') AS country, COALESCE(region, '') AS region, \
    COALESCE(network, '') AS network, COALESCE(entry, '') AS entry, COALESCE(tags, '') AS tags";

impl Host {
    pub async fn select(db: impl PgExecutor<'_>, where_sql: &'static str, binds: &[&str]) -> sqlx::Result<Vec<Self>> {
        let sql = format!("SELECT {HOST_COLUMNS} FROM hosts WHERE {where_sql}");
        let mut q = sqlx::query_as::<_, Self>(sqlx::AssertSqlSafe(sql));
        for b in binds {
            q = q.bind(*b);
        }
        q.fetch_all(db).await
    }

    pub async fn list(db: impl PgExecutor<'_>) -> sqlx::Result<Vec<Self>> {
        Self::select(db, "TRUE ORDER BY inbound_id, id", &[]).await
    }

    /// TLS 握手里客户端会发的域名：没填 SNI 时就是地址。
    pub fn server_name(&self) -> &str {
        if self.sni.is_empty() { &self.address } else { &self.sni }
    }
}
