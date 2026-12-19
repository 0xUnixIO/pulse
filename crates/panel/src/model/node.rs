//! 节点。

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgExecutor;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    pub name: String,
    /// 公网地址（域名或 IP）：中转从这里连过来，节点证书和面板显示也用它。
    pub address: String,
    pub acme_email: String,
    /// 逗号或换行分隔的面板域名，本节点的入口把它们反向代理给面板。
    pub panel_domain: String,
    /// 额外的反向代理，每行 `域名 host:port` 或 `域名:端口`。
    pub extra_proxies: String,
    /// AnyTLS 入口端口，0 表示 443。
    pub https_port: i32,
    /// 机器到期时间（与 Go 一样，没有时输出 null）。
    #[serde(with = "crate::time::go_opt", default)]
    pub expire_at: OptTime,
    pub panel_url: String,
    /// 机器价格，单位为分；None 表示没填。
    pub price_cents: Option<i32>,
    /// 价格币种，ISO 4217 三个大写字母。
    pub price_currency: String,
    /// 每次付款覆盖几个月：1 月付，12 年付。
    pub price_period_months: i32,
    pub remark: String,
    pub disabled: bool,
}

/// 文本列里可为空的时间。
pub type OptTime = Option<DateTime<Utc>>;

pub const NODE_COLUMNS: &str = "id, COALESCE(name, '') AS name, address, \
    COALESCE(acme_email, '') AS acme_email, COALESCE(panel_domain, '') AS panel_domain, \
    COALESCE(extra_proxies, '') AS extra_proxies, COALESCE(https_port, 0)::int4 AS https_port, \
    expire_at, COALESCE(panel_url, '') AS panel_url, price_cents, price_currency, price_period_months, \
    COALESCE(remark, '') AS remark, disabled";

impl Node {
    pub async fn select(db: impl PgExecutor<'_>, where_sql: &'static str, binds: &[&str]) -> sqlx::Result<Vec<Self>> {
        let sql = format!("SELECT {NODE_COLUMNS} FROM nodes WHERE {where_sql}");
        let mut q = sqlx::query_as::<_, NodeRow>(sqlx::AssertSqlSafe(sql));
        for b in binds {
            q = q.bind(*b);
        }
        Ok(q.fetch_all(db).await?.into_iter().map(Into::into).collect())
    }

    pub async fn get(db: impl PgExecutor<'_>, id: &str) -> sqlx::Result<Option<Self>> {
        Ok(Self::select(db, "id = $1", &[id]).await?.into_iter().next())
    }

    pub async fn list(db: impl PgExecutor<'_>) -> sqlx::Result<Vec<Self>> {
        Self::select(db, "TRUE ORDER BY name, id", &[]).await
    }

    /// 节点的公网地址（主机名或 IP），中转时其他节点据此连过来。
    pub fn public_host(&self) -> Option<String> {
        let a = self.address.trim().trim_start_matches('[').trim_end_matches(']');
        (!a.is_empty()).then(|| a.to_string())
    }

    /// AnyTLS 入口端口。
    pub fn entry_port(&self) -> u16 {
        u16::try_from(self.https_port).ok().filter(|&p| p > 0).unwrap_or(443)
    }
}

#[derive(sqlx::FromRow)]
struct NodeRow {
    id: String,
    name: String,
    address: String,
    acme_email: String,
    panel_domain: String,
    extra_proxies: String,
    https_port: i32,
    expire_at: Option<String>,
    panel_url: String,
    price_cents: Option<i32>,
    price_currency: String,
    price_period_months: i32,
    remark: String,
    disabled: bool,
}

impl From<NodeRow> for Node {
    fn from(r: NodeRow) -> Self {
        Self {
            expire_at: r.expire_at.as_deref().and_then(crate::time::parse),
            id: r.id,
            name: r.name,
            address: r.address,
            acme_email: r.acme_email,
            panel_domain: r.panel_domain,
            extra_proxies: r.extra_proxies,
            https_port: r.https_port,
            panel_url: r.panel_url,
            price_cents: r.price_cents,
            price_currency: r.price_currency,
            price_period_months: r.price_period_months,
            remark: r.remark,
            disabled: r.disabled,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_host_is_the_address() {
        let n = |a: &str| Node { address: a.into(), ..Default::default() };
        assert_eq!(n(" cdn-hinet-01.example.com ").public_host().as_deref(), Some("cdn-hinet-01.example.com"));
        assert_eq!(n("[2001:db8::1]").public_host().as_deref(), Some("2001:db8::1"));
        assert_eq!(n("").public_host(), None);
    }
}
