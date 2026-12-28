//! 用户和用户的入站授权。

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgExecutor;

pub const STATUS_ACTIVE: &str = "active";
pub const STATUS_DISABLED: &str = "disabled";
pub const STATUS_LIMITED: &str = "limited";
pub const STATUS_EXPIRED: &str = "expired";

pub const RESET_NO: &str = "no_reset";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub username: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(default, with = "crate::time::go_opt", skip_serializing_if = "Option::is_none")]
    pub expire_at: Option<DateTime<Utc>>,
    pub data_limit_reset_strategy: String,
    #[serde(rename = "traffic_limit_bytes")]
    pub traffic_limit: i64,
    #[serde(rename = "plan_traffic_limit_bytes")]
    pub plan_traffic_limit: i64,
    /// 计费流量（网卡实测 × 线路倍率），本周期，账本求和。
    pub upload_bytes: i64,
    pub download_bytes: i64,
    pub used_bytes: i64,
    /// 原始流量（网卡实测，不乘倍率），本周期，账本求和。
    pub raw_upload_bytes: i64,
    pub raw_download_bytes: i64,
    #[serde(default, with = "crate::time::go_opt", skip_serializing_if = "Option::is_none")]
    pub last_traffic_reset_at: Option<DateTime<Utc>>,
    #[serde(default, with = "crate::time::go_opt", skip_serializing_if = "Option::is_none")]
    pub online_at: Option<DateTime<Utc>>,
    pub connections: i64,
    pub devices: i64,
    #[serde(with = "crate::time::go")]
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sub_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stripe_customer_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub current_plan_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub email: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub secret: String,
    pub is_admin: bool,
    /// 流量用完自动开始下一期。
    pub auto_traffic_reset: bool,
    /// 已付费、还没开始的期：期数、天数之和、流量之和（见 [`crate::domain::periods`]）。
    pub queued_periods: i64,
    pub queued_days: i64,
    pub queued_bytes: i64,
}

/// 读用户用的列，与 [`User::from_row`] 对应。用量是账本 `usage_daily` 的合计（本周期），用户表上不存。
pub const USER_COLUMNS: &str = "id, COALESCE(username, '') AS username, COALESCE(status, '') AS status, COALESCE(note, '') AS note, \
    expire_at, COALESCE(data_limit_reset_strategy, '') AS data_limit_reset_strategy, \
    COALESCE(traffic_limit_bytes, 0) AS traffic_limit_bytes, COALESCE(plan_traffic_limit_bytes, 0) AS plan_traffic_limit_bytes, \
    (SELECT COALESCE(SUM(d.billed_up), 0)::int8 FROM usage_daily d WHERE d.user_id = users.id) AS upload_bytes, \
    (SELECT COALESCE(SUM(d.billed_down), 0)::int8 FROM usage_daily d WHERE d.user_id = users.id) AS download_bytes, \
    (SELECT COALESCE(SUM(d.up_bytes), 0)::int8 FROM usage_daily d WHERE d.user_id = users.id) AS raw_upload_bytes, \
    (SELECT COALESCE(SUM(d.down_bytes), 0)::int8 FROM usage_daily d WHERE d.user_id = users.id) AS raw_download_bytes, \
    last_traffic_reset_at, online_at, COALESCE(connections, 0) AS connections, COALESCE(devices, 0) AS devices, \
    COALESCE(created_at, '') AS created_at, COALESCE(sub_token, '') AS sub_token, COALESCE(stripe_customer_id, '') AS stripe_customer_id, \
    COALESCE(current_plan_id, '') AS current_plan_id, COALESCE(email, '') AS email, secret, is_admin, auto_traffic_reset, \
    (SELECT COUNT(*) FROM user_periods q WHERE q.user_id = users.id) AS queued_periods, \
    (SELECT COALESCE(SUM(q.days), 0)::int8 FROM user_periods q WHERE q.user_id = users.id) AS queued_days, \
    (SELECT COALESCE(SUM(q.traffic_bytes), 0)::int8 FROM user_periods q WHERE q.user_id = users.id) AS queued_bytes";

#[derive(sqlx::FromRow)]
struct UserRow {
    id: String,
    username: String,
    status: String,
    note: String,
    expire_at: Option<String>,
    data_limit_reset_strategy: String,
    traffic_limit_bytes: i64,
    plan_traffic_limit_bytes: i64,
    upload_bytes: i64,
    download_bytes: i64,
    raw_upload_bytes: i64,
    raw_download_bytes: i64,
    last_traffic_reset_at: Option<String>,
    online_at: Option<String>,
    connections: i64,
    devices: i64,
    created_at: String,
    sub_token: String,
    stripe_customer_id: String,
    current_plan_id: String,
    email: String,
    secret: String,
    is_admin: bool,
    auto_traffic_reset: bool,
    queued_periods: i64,
    queued_days: i64,
    queued_bytes: i64,
}

impl From<UserRow> for User {
    fn from(r: UserRow) -> Self {
        let t = |s: &Option<String>| s.as_deref().and_then(crate::time::parse);
        Self {
            used_bytes: r.upload_bytes.saturating_add(r.download_bytes),
            status: if r.status.is_empty() { STATUS_ACTIVE.into() } else { r.status },
            data_limit_reset_strategy: if r.data_limit_reset_strategy.is_empty() { RESET_NO.into() } else { r.data_limit_reset_strategy },
            expire_at: t(&r.expire_at),
            last_traffic_reset_at: t(&r.last_traffic_reset_at),
            online_at: t(&r.online_at),
            created_at: crate::time::parse(&r.created_at).unwrap_or_else(crate::time::zero),
            id: r.id,
            username: r.username,
            note: r.note,
            traffic_limit: r.traffic_limit_bytes,
            plan_traffic_limit: r.plan_traffic_limit_bytes,
            upload_bytes: r.upload_bytes,
            download_bytes: r.download_bytes,
            raw_upload_bytes: r.raw_upload_bytes,
            raw_download_bytes: r.raw_download_bytes,
            connections: r.connections,
            devices: r.devices,
            sub_token: r.sub_token,
            stripe_customer_id: r.stripe_customer_id,
            current_plan_id: r.current_plan_id,
            email: r.email,
            secret: r.secret,
            is_admin: r.is_admin,
            auto_traffic_reset: r.auto_traffic_reset,
            queued_periods: r.queued_periods,
            queued_days: r.queued_days,
            queued_bytes: r.queued_bytes,
        }
    }
}

impl User {
    /// 按 id 读。
    pub async fn get(db: impl PgExecutor<'_>, id: &str) -> sqlx::Result<Option<Self>> {
        let sql = format!("SELECT {USER_COLUMNS} FROM users WHERE id = $1");
        Ok(sqlx::query_as::<_, UserRow>(sqlx::AssertSqlSafe(sql)).bind(id).fetch_optional(db).await?.map(Into::into))
    }

    /// 任意条件读多个：`where_sql` 是 `WHERE` 之后的部分（可带 ORDER BY），只能用 `$n` 绑定参数。
    pub async fn select(db: impl PgExecutor<'_>, where_sql: &'static str, binds: &[&str]) -> sqlx::Result<Vec<Self>> {
        let sql = format!("SELECT {USER_COLUMNS} FROM users WHERE {where_sql}");
        let mut q = sqlx::query_as::<_, UserRow>(sqlx::AssertSqlSafe(sql));
        for b in binds {
            q = q.bind(*b);
        }
        Ok(q.fetch_all(db).await?.into_iter().map(Into::into).collect())
    }

    pub async fn by_sub_token(db: impl PgExecutor<'_>, token: &str) -> sqlx::Result<Option<Self>> {
        Ok(Self::select(db, "sub_token = $1", &[token]).await?.into_iter().next())
    }

    pub async fn list(db: impl PgExecutor<'_>) -> sqlx::Result<Vec<Self>> {
        Self::select(db, "TRUE ORDER BY created_at", &[]).await
    }

    /// 实际状态：停用 > 到期 > 超流量 > 正常。与 Go 的 `EffectiveStatusAt` 相同。
    pub fn effective_status_at(&self, now: DateTime<Utc>) -> &'static str {
        if self.status == STATUS_DISABLED {
            return STATUS_DISABLED;
        }
        if self.expire_at.is_some_and(|e| now > e) {
            return STATUS_EXPIRED;
        }
        if self.exhausted() {
            return STATUS_LIMITED;
        }
        STATUS_ACTIVE
    }

    pub fn effective_status(&self) -> &'static str {
        self.effective_status_at(Utc::now())
    }

    pub fn enabled_at(&self, now: DateTime<Utc>) -> bool {
        self.effective_status_at(now) == STATUS_ACTIVE
    }

    /// 有额度且已用完。
    pub fn exhausted(&self) -> bool {
        self.traffic_limit > 0 && self.used_bytes >= self.traffic_limit
    }

    /// 剩余流量，超用时为 0；不限流量的也是 0。
    pub fn remaining_traffic(&self) -> i64 {
        (self.traffic_limit - self.used_bytes).max(0)
    }
}

/// 用户对某个入站的授权和凭据。`group_id` 非空表示来自用户组。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, sqlx::FromRow)]
pub struct UserInbound {
    pub id: String,
    pub user_id: String,
    pub inbound_id: String,
    #[sqlx(try_from = "String")]
    pub created_at: GoTime,
    pub group_id: String,
}

/// 文本列里的时间，读出时解析。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct GoTime(pub DateTime<Utc>);

impl From<String> for GoTime {
    fn from(s: String) -> Self {
        Self(crate::time::parse(&s).unwrap_or_else(crate::time::zero))
    }
}

impl std::ops::Deref for GoTime {
    type Target = DateTime<Utc>;

    fn deref(&self) -> &DateTime<Utc> {
        &self.0
    }
}

pub const USER_INBOUND_COLUMNS: &str = "id, user_id, inbound_id, COALESCE(created_at, '') AS created_at, COALESCE(group_id, '') AS group_id";

impl UserInbound {
    pub async fn select(db: impl PgExecutor<'_>, where_sql: &'static str, binds: &[&str]) -> sqlx::Result<Vec<Self>> {
        let sql = format!("SELECT {USER_INBOUND_COLUMNS} FROM user_inbounds WHERE {where_sql}");
        let mut q = sqlx::query_as::<_, Self>(sqlx::AssertSqlSafe(sql));
        for b in binds {
            q = q.bind(*b);
        }
        q.fetch_all(db).await
    }

    pub async fn by_user(db: impl PgExecutor<'_>, user_id: &str) -> sqlx::Result<Vec<Self>> {
        Self::select(db, "user_id = $1 ORDER BY created_at, id", &[user_id]).await
    }
}

mod serde_impl {
    use super::GoTime;

    impl serde::Serialize for GoTime {
        fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            crate::time::go::serialize(&self.0, s)
        }
    }

    impl<'de> serde::Deserialize<'de> for GoTime {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            crate::time::go::deserialize(d).map(GoTime)
        }
    }
}
