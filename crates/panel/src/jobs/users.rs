//! 用户的定时任务：按周期（天/周/月/年）重置流量，每分钟检查一次。
//!
//! 流量用完时拿有效期换流量（自动重置）不在这里，由用量入账调用 `domain::users::auto_reset_if_limited`。

use std::time::Duration;

use chrono::{DateTime, Utc};
use tokio_util::sync::CancellationToken;

use crate::domain;
use crate::model::User;
use crate::state::AppState;

/// 登记本模块的定时任务（用 [`super::every`]）。
pub fn start(state: &AppState, stop: &CancellationToken) {
    let state = state.clone();
    // 与 Go 一样启动时先跑一次
    super::every(stop, "reset-traffic", Duration::from_secs(60), Duration::ZERO, move || {
        let state = state.clone();
        async move {
            reset_due(&state, Utc::now()).await?;
            Ok(())
        }
    });
}

/// 是否到了按周期重置的时间：从上次重置（没有则从注册）起满一个周期。与 Go `ShouldResetTraffic` 相同。
pub fn should_reset(user: &User, now: DateTime<Utc>) -> bool {
    domain::users::next_traffic_reset_at(user).is_some_and(|next| now >= next)
}

/// 重置所有到期用户的流量，返回重置的人数。规则与 Go `ResetTraffic` 相同：清零已用流量和按节点按天的明细，
/// 记下本次重置时间；有套餐基础额度时把限额还原成它（去掉续费叠加的部分）。
/// 某个用户失败只记日志，不影响其他用户。
pub async fn reset_due(state: &AppState, now: DateTime<Utc>) -> sqlx::Result<usize> {
    let users = User::select(&state.db, "COALESCE(data_limit_reset_strategy, '') IN ('day', 'week', 'month', 'year')", &[]).await?;
    let mut n = 0;
    for u in users.iter().filter(|u| should_reset(u, now)) {
        match reset_one(state, &u.id, now).await {
            Ok(()) => n += 1,
            Err(e) => tracing::warn!(user = %u.username, "按周期重置流量失败: {e}"),
        }
    }
    if n > 0 {
        // 超流量的用户恢复可用
        state.nodes_changed();
        tracing::info!(users = n, "已按周期重置流量");
    }
    Ok(n)
}

async fn reset_one(state: &AppState, user_id: &str, now: DateTime<Utc>) -> sqlx::Result<()> {
    let mut tx = state.db.begin().await?;
    domain::users::reset_traffic(&mut tx, user_id, now).await?;
    sqlx::query("UPDATE users SET traffic_limit_bytes = plan_traffic_limit_bytes WHERE id = $1 AND plan_traffic_limit_bytes > 0")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as Span;

    fn user(strategy: &str, created: DateTime<Utc>, last: Option<DateTime<Utc>>) -> User {
        User { data_limit_reset_strategy: strategy.into(), created_at: created, last_traffic_reset_at: last, ..Default::default() }
    }

    fn t(s: &str) -> DateTime<Utc> {
        crate::time::parse(s).unwrap()
    }

    #[test]
    fn no_reset_never_resets() {
        let now = Utc::now();
        assert!(!should_reset(&user("no_reset", now - Span::days(365), None), now));
        assert!(!should_reset(&user("", now - Span::days(365), None), now));
        assert!(!should_reset(&user("hourly", now - Span::days(365), None), now));
    }

    #[test]
    fn day_counts_from_created_or_last_reset() {
        let now = Utc::now();
        assert!(should_reset(&user("day", now - Span::hours(25), None), now));
        assert!(!should_reset(&user("day", now - Span::hours(23), None), now));
        assert!(should_reset(&user("day", now - Span::hours(24), None), now));
        let created = now - Span::days(100);
        assert!(!should_reset(&user("day", created, Some(now - Span::hours(23))), now));
        assert!(should_reset(&user("day", created, Some(now - Span::hours(25))), now));
    }

    #[test]
    fn week_month_year_use_go_add_date() {
        let now = t("2026-03-15T12:00:00Z");
        assert!(should_reset(&user("month", t("2026-02-14T12:00:00Z"), None), now));
        assert!(!should_reset(&user("month", t("2026-02-28T12:00:00Z"), None), now));
        assert!(should_reset(&user("week", t("2026-03-08T12:00:00Z"), None), now));
        assert!(!should_reset(&user("week", t("2026-03-08T12:00:01Z"), None), now));
        // 1 月 31 日加一个月是 3 月 3 日（Go AddDate 的顺延），不是 2 月 28 日
        let jan31 = t("2027-01-31T00:00:00Z");
        assert!(!should_reset(&user("month", jan31, None), t("2027-03-02T23:59:59Z")));
        assert!(should_reset(&user("month", jan31, None), t("2027-03-03T00:00:00Z")));
        assert!(!should_reset(&user("year", t("2026-03-15T12:00:01Z"), None), t("2027-03-15T12:00:00Z")));
        assert!(should_reset(&user("year", t("2026-03-15T12:00:00Z"), None), t("2027-03-15T12:00:00Z")));
    }
}
