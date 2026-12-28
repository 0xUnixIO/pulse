//! 付费流量的发放：一份套餐是一期（流量 + 天数），买多份、续费是往后排更多期。
//!
//! - 每开始一期发一次流量，加到剩余流量上；付一份只发一次，用户能用的总量不会超过付费买的。
//! - 当期满了天数，或者流量提前用完（当期剩下的天数作废），开始下一期。
//! - 没有下一期时，流量用完或到期就停，到期后剩余流量作废；这时续费马上开始新的一期。
//!
//! 没开始的期在 `user_periods` 表里。`users.expire_at` 是全部期用完的时间，所以按时开始下一期时它不变。
//! 所有改动先锁用户行：入账、续费、换期几处同时触发时，后来的看到的是改完的数据，同一期不会发两次。

use chrono::{DateTime, TimeDelta, Utc};
use sqlx::{PgConnection, PgPool};

use super::users::reset_traffic;
use crate::model::User;
use crate::model::user::{RESET_NO, STATUS_ACTIVE, STATUS_DISABLED, STATUS_LIMITED};
use crate::payment::expire_after;

/// 买的东西：`count` 期，每期 `traffic` 字节（0 为不限）、`days` 天（0 为永久）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Purchase {
    pub traffic: i64,
    pub days: i64,
    pub count: i64,
}

/// 当期结束的时间；不限期时为 `None`。
pub fn current_end(user: &User) -> Option<DateTime<Utc>> {
    let days = TimeDelta::try_days(user.queued_days)?;
    user.expire_at?.checked_sub_signed(days)
}

/// 不能提前开始下一期的原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Disabled,
    Expired,
    TrafficLeft,
    NoneQueued,
}

pub fn check_early_start(user: &User, now: DateTime<Utc>) -> Result<(), Refusal> {
    match user.effective_status_at(now) {
        STATUS_DISABLED => Err(Refusal::Disabled),
        STATUS_LIMITED if user.queued_periods > 0 => Ok(()),
        STATUS_LIMITED => Err(Refusal::NoneQueued),
        STATUS_ACTIVE => Err(Refusal::TrafficLeft),
        _ => Err(Refusal::Expired),
    }
}

async fn lock(tx: &mut PgConnection, user_id: &str) -> sqlx::Result<Option<User>> {
    sqlx::query("SELECT id FROM users WHERE id = $1 FOR UPDATE").bind(user_id).execute(&mut *tx).await?;
    User::get(&mut *tx, user_id).await
}

/// 往后排 `count` 期。
pub async fn append(tx: &mut PgConnection, user_id: &str, traffic: i64, days: i64, count: i64) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO user_periods (user_id, traffic_bytes, days) SELECT $1, $2, $3 FROM generate_series(1, $4)")
        .bind(user_id)
        .bind(traffic)
        .bind(days)
        .bind(count)
        .execute(tx)
        .await?;
    Ok(())
}

/// 发流量：剩余的加上新的（`traffic` 为 0 时变成不限），已用清零。剩余已经并进额度，账本从头记。
async fn grant(tx: &mut PgConnection, user_id: &str, carried: i64, traffic: i64, now: DateTime<Utc>) -> sqlx::Result<()> {
    let limit = if traffic == 0 { 0 } else { carried.saturating_add(traffic) };
    sqlx::query("UPDATE users SET traffic_limit_bytes = $2, plan_traffic_limit_bytes = $3 WHERE id = $1")
        .bind(user_id)
        .bind(limit)
        .bind(traffic)
        .execute(&mut *tx)
        .await?;
    reset_traffic(tx, user_id, now).await?;
    Ok(())
}

/// 开始排在最前面的一期；没有排队的返回 `false`。
async fn start_next(tx: &mut PgConnection, user_id: &str, carried: i64, now: DateTime<Utc>) -> sqlx::Result<bool> {
    let next: Option<i64> =
        sqlx::query_scalar("DELETE FROM user_periods WHERE id = (SELECT id FROM user_periods WHERE user_id = $1 ORDER BY id LIMIT 1) RETURNING traffic_bytes")
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(traffic) = next else { return Ok(false) };
    grant(tx, user_id, carried, traffic, now).await?;
    Ok(true)
}

async fn set_expiry(tx: &mut PgConnection, user_id: &str, expire_at: Option<DateTime<Utc>>) -> sqlx::Result<()> {
    sqlx::query("UPDATE users SET expire_at = $2 WHERE id = $1").bind(user_id).bind(expire_at.map(crate::time::format)).execute(tx).await?;
    Ok(())
}

/// 按周期重置的用户，当期之后还剩几个周期：（每期流量, 每期天数, 期数）。没有、不限期或不限流量时为 `None`。
fn cycles_left(user: &User, now: DateTime<Utc>) -> Option<(i64, i64, i64)> {
    let days = match user.data_limit_reset_strategy.as_str() {
        "day" => 1,
        "week" => 7,
        "month" => 30,
        "year" => 365,
        _ => return None,
    };
    let traffic = if user.plan_traffic_limit > 0 { user.plan_traffic_limit } else { user.traffic_limit };
    let left = (user.expire_at? - now).num_seconds() - user.queued_days * 86400;
    // 不足一个周期的零头算当期的
    let count = (left - 1).div_euclid(days * 86400);
    (count > 0 && user.traffic_limit > 0).then_some((traffic, days, count))
}

/// 给已有用户加上买的期，状态恢复为正常。当期还能用就只排队；已到期、流量用完或原来不限期的，马上开始新的一期。
/// `plan_id` 有值时（商店购买）改成这个套餐，并取消按周期重置：付费用户的流量只按期发。
/// 原来按周期重置的，剩余有效期里还没发的流量先换成排队的期，不因为取消重置而作废。
/// 用户不存在时返回 `false`。
pub async fn purchase(tx: &mut PgConnection, user_id: &str, p: Purchase, plan_id: Option<&str>, now: DateTime<Utc>) -> sqlx::Result<bool> {
    let Some(mut user) = lock(tx, user_id).await? else { return Ok(false) };
    if plan_id.is_some()
        && let Some((traffic, days, count)) = cycles_left(&user, now)
    {
        append(tx, user_id, traffic, days, count).await?;
        user.queued_periods += count;
        user.queued_days += days * count;
    }
    sqlx::query(
        "UPDATE users SET status = 'active', current_plan_id = COALESCE($2, current_plan_id),
            data_limit_reset_strategy = CASE WHEN $2::text IS NULL THEN data_limit_reset_strategy ELSE $3 END
         WHERE id = $1",
    )
    .bind(user_id)
    .bind(plan_id)
    .bind(RESET_NO)
    .execute(&mut *tx)
    .await?;

    let expired = user.expire_at.is_some_and(|e| e <= now);
    let carried = if expired { 0 } else { user.remaining_traffic() };
    if p.days == 0 {
        // 永久的没有“当期结束”，排队没有意义：流量一次发完
        grant(tx, user_id, carried, p.traffic.saturating_mul(p.count), now).await?;
        set_expiry(tx, user_id, None).await?;
        return Ok(true);
    }
    append(tx, user_id, p.traffic, p.days, p.count).await?;
    let days = p.days.saturating_mul(p.count);
    match user.expire_at {
        Some(e) if !expired && !user.exhausted() => set_expiry(tx, user_id, expire_after(e, days)).await?,
        _ => {
            set_expiry(tx, user_id, expire_after(now, user.queued_days.saturating_add(days))).await?;
            start_next(tx, user_id, carried, now).await?;
        }
    }
    Ok(true)
}

/// 流量用完时提前开始下一期：当期剩下的天数作废，到期时间改为从现在起排队的天数之和。
/// `auto_only` 为真时只处理开了「用完自动开始下一期」的用户。返回是否开始了。
pub async fn start_early(db: &PgPool, user_id: &str, now: DateTime<Utc>, auto_only: bool) -> sqlx::Result<bool> {
    let mut tx = db.begin().await?;
    let Some(user) = lock(&mut tx, user_id).await? else { return Ok(false) };
    if (auto_only && !user.auto_traffic_reset) || check_early_start(&user, now).is_err() {
        return Ok(false);
    }
    if user.expire_at.is_some() {
        set_expiry(&mut tx, user_id, expire_after(now, user.queued_days)).await?;
    }
    start_next(&mut tx, user_id, 0, now).await?;
    tx.commit().await?;
    tracing::info!(user = %user.username, left = user.queued_periods - 1, "流量用完，提前开始下一期");
    Ok(true)
}

/// 当期满了就开始下一期，剩余流量带过去，到期时间不变。面板停得久、过了不止一期时连着开始。返回是否开始了。
pub async fn start_due(db: &PgPool, user_id: &str, now: DateTime<Utc>) -> sqlx::Result<bool> {
    let mut tx = db.begin().await?;
    let mut started = false;
    while let Some(user) = lock(&mut tx, user_id).await? {
        if !is_due(&user, now) || !start_next(&mut tx, user_id, user.remaining_traffic(), now).await? {
            break;
        }
        started = true;
    }
    tx.commit().await?;
    Ok(started)
}

/// 当期已满、后面还有排队的期。全部到期（如管理员把到期时间改到了过去）的不再开始。
pub fn is_due(user: &User, now: DateTime<Utc>) -> bool {
    user.queued_periods > 0 && user.expire_at.is_some_and(|e| e > now) && current_end(user).is_some_and(|e| e <= now)
}
