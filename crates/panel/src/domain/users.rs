//! 用户的创建和流量重置。

use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgExecutor};

use crate::http::auth::random_hex;
use crate::model::User;
use crate::model::user::{RESET_NO, STATUS_ACTIVE, TRAFFIC_RESET_COST_DAYS};

/// 新用户的可设字段；id、订阅令牌、凭据、创建时间自动生成。
#[derive(Clone, Debug, Default)]
pub struct NewUser {
    pub username: String,
    /// 空则为 active。
    pub status: String,
    pub note: String,
    pub expire_at: Option<DateTime<Utc>>,
    /// 空则为 no_reset。
    pub data_limit_reset_strategy: String,
    pub traffic_limit: i64,
    pub plan_traffic_limit: i64,
    pub stripe_customer_id: String,
    pub current_plan_id: String,
    pub email: String,
    pub auto_traffic_reset: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum CreateError {
    #[error("username already exists")]
    UsernameTaken,
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

pub async fn create(db: impl PgExecutor<'_>, n: NewUser) -> Result<User, CreateError> {
    let id = crate::ids::next_string();
    let status = if n.status.is_empty() { STATUS_ACTIVE.to_string() } else { n.status };
    let strategy = if n.data_limit_reset_strategy.is_empty() { RESET_NO.to_string() } else { n.data_limit_reset_strategy };
    let r = sqlx::query(
        "INSERT INTO users (id, username, status, note, expire_at, data_limit_reset_strategy, traffic_limit_bytes,
            plan_traffic_limit_bytes, connections, devices, created_at, sub_token, stripe_customer_id, current_plan_id, email, secret,
            password, is_admin, auto_traffic_reset)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 0, 0, $9, $10, $11, $12, $13, $14, '', FALSE, $15)",
    )
    .bind(&id)
    .bind(&n.username)
    .bind(&status)
    .bind(&n.note)
    .bind(n.expire_at.map(crate::time::format))
    .bind(&strategy)
    .bind(n.traffic_limit)
    .bind(n.plan_traffic_limit)
    .bind(crate::time::now())
    .bind(random_hex(16))
    .bind(&n.stripe_customer_id)
    .bind(&n.current_plan_id)
    .bind(&n.email)
    .bind(random_hex(16))
    .bind(n.auto_traffic_reset)
    .execute(db)
    .await;
    match r {
        Ok(_) => Ok(User {
            id,
            username: n.username,
            status,
            note: n.note,
            expire_at: n.expire_at,
            data_limit_reset_strategy: strategy,
            traffic_limit: n.traffic_limit,
            plan_traffic_limit: n.plan_traffic_limit,
            stripe_customer_id: n.stripe_customer_id,
            current_plan_id: n.current_plan_id,
            email: n.email,
            auto_traffic_reset: n.auto_traffic_reset,
            ..Default::default()
        }),
        Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("23505") => Err(CreateError::UsernameTaken),
        Err(e) => Err(e.into()),
    }
}

/// 清零用户的已用流量：清掉账本（已用流量就是账本求和），记下重置时间。
pub async fn reset_traffic(tx: &mut PgConnection, user_id: &str, now: DateTime<Utc>) -> sqlx::Result<bool> {
    let n = sqlx::query("UPDATE users SET last_traffic_reset_at = $2 WHERE id = $1")
        .bind(user_id)
        .bind(crate::time::format(now))
        .execute(&mut *tx)
        .await?
        .rows_affected();
    sqlx::query("DELETE FROM usage_daily WHERE user_id = $1").bind(user_id).execute(&mut *tx).await?;
    Ok(n > 0)
}

/// 该用户有授权的节点（改动用户后要给这些节点重新下发配置）。
pub async fn node_ids(db: impl PgExecutor<'_>, user_id: &str) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("SELECT DISTINCT ib.node_id FROM user_inbounds ui JOIN inbounds ib ON ib.id = ui.inbound_id WHERE ui.user_id = $1")
        .bind(user_id)
        .fetch_all(db)
        .await
}

/// 下一次自动重置流量的时间：从上次重置（没有则从注册）起按周期推算。不自动重置时为 `None`。
pub fn next_traffic_reset_at(user: &User) -> Option<DateTime<Utc>> {
    let base = user.last_traffic_reset_at.unwrap_or(user.created_at);
    match user.data_limit_reset_strategy.as_str() {
        "day" => Some(base + chrono::Duration::hours(24)),
        "week" => Some(crate::time::add_date(base, 0, 0, 7)),
        "month" => Some(crate::time::add_date(base, 0, 1, 0)),
        "year" => Some(crate::time::add_date(base, 1, 0, 0)),
        _ => None,
    }
}

/// 用有效期换流量：清零已用流量，到期时间提前 [`TRAFFIC_RESET_COST_DAYS`] 天。
/// 条件（状态、有用量、到期时间够长）在同一条 UPDATE 里判断，与用量入账并发时不会多扣或漏扣。
/// 不满足条件时返回 `Ok(false)`，具体原因用 [`User::check_traffic_reset`] 给出。
/// 和手动重置一样清掉账本（已用流量就是账本求和）。
pub async fn reset_for_validity(db: &sqlx::PgPool, user_id: &str, now: DateTime<Utc>) -> sqlx::Result<bool> {
    let mut tx = db.begin().await?;
    let n = sqlx::query(
        r#"UPDATE users SET last_traffic_reset_at = to_char($2::timestamptz AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
            expire_at = to_char((expire_at::timestamptz - make_interval(days => $3)) AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"')
         WHERE id = $1 AND status IN ('active', 'limited')
           AND (SELECT COALESCE(SUM(d.billed_up + d.billed_down), 0) FROM usage_daily d WHERE d.user_id = users.id) > 0
           AND expire_at IS NOT NULL AND expire_at <> '' AND expire_at::timestamptz > $2::timestamptz + make_interval(days => $3)"#,
    )
    .bind(user_id)
    .bind(now)
    .bind(TRAFFIC_RESET_COST_DAYS as i32)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n > 0 {
        sqlx::query("DELETE FROM usage_daily WHERE user_id = $1").bind(user_id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(n > 0)
}

/// 开了自动重置的用户刚用完流量时，立即用有效期换流量。返回是否重置了。
/// 用量入账之后、用户自己打开开关时调用；重置后调用方要 `nodes_changed()`。
pub async fn auto_reset_if_limited(db: &sqlx::PgPool, user_id: &str, now: DateTime<Utc>) -> sqlx::Result<bool> {
    let Some(user) = User::get(db, user_id).await? else {
        return Ok(false);
    };
    if !user.auto_traffic_reset || user.effective_status_at(now) != crate::model::user::STATUS_LIMITED {
        return Ok(false);
    }
    if user.check_traffic_reset(now).is_err() {
        return Ok(false);
    }
    let done = reset_for_validity(db, user_id, now).await?;
    if done {
        tracing::info!(user = %user.username, days = TRAFFIC_RESET_COST_DAYS, "流量用尽，已自动重置并扣减有效期");
    }
    Ok(done)
}
