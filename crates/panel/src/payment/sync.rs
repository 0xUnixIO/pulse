//! 定期对照 Stripe 的订阅状态，补上漏掉的回调（取消、欠费、续期）。与 Go 的 `SyncSubscriptions` 相同。

use chrono::DateTime;

use super::model::Order;
use super::stripe::Stripe;
use super::webhook::NO_OTHER_PAID_SUBSCRIPTION;
use crate::jobs::JobResult;
use crate::state::AppState;

pub async fn run(state: &AppState) -> JobResult {
    // 测试环境的商店已删除，只查 live
    let Some(key) = super::secret_key(state).await? else { return Ok(()) };
    let stripe = Stripe::new(key);
    let orders = Order::select(&state.db, "status = 'paid' AND COALESCE(stripe_subscription_id, '') <> '' ORDER BY created_at", &[]).await?;
    let mut changed = false;
    for order in &orders {
        let sub = match stripe.get_subscription(&order.stripe_subscription_id).await {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(subscription = %order.stripe_subscription_id, "查询 Stripe 订阅失败: {e}");
                continue;
            }
        };
        match sub.status.as_str() {
            "canceled" | "unpaid" | "incomplete_expired" => changed |= ended(state, order).await?,
            "past_due" => tracing::info!(subscription = %order.stripe_subscription_id, user = %order.user_id, "订阅欠费中"),
            "active" | "trialing" => {
                if let Some(end) = sub.current_period_end.and_then(|t| DateTime::from_timestamp(t, 0)) {
                    changed |= extend_expiry(state, &order.user_id, end).await?;
                }
            }
            _ => {}
        }
    }
    if changed {
        state.nodes_changed();
    }
    Ok(())
}

/// 订阅已结束：订单标为失败（已退款等其他状态不动），用户没有别的已付款订阅时停用。
async fn ended(state: &AppState, order: &Order) -> sqlx::Result<bool> {
    sqlx::query("UPDATE orders SET status = 'failed' WHERE id = $1 AND status = 'paid'").bind(&order.id).execute(&state.db).await?;
    if order.user_id.is_empty() {
        return Ok(false);
    }
    let n = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE users SET status = 'disabled', current_plan_id = '' WHERE id = $1 AND COALESCE(NULLIF(status, ''), 'active') = 'active'
            AND {NO_OTHER_PAID_SUBSCRIPTION}"
    )))
    .bind(&order.user_id)
    .bind(&order.stripe_subscription_id)
    .execute(&state.db)
    .await?
    .rows_affected();
    if n > 0 {
        tracing::info!(user = %order.user_id, subscription = %order.stripe_subscription_id, "订阅已取消，用户已停用");
    }
    Ok(n > 0)
}

/// 订阅有效：到期时间早于 Stripe 当前账期结束时间（或不限期）时补到账期结束。
/// 只延长不缩短：买多份时有效期可能已累计到账期之后。
async fn extend_expiry(state: &AppState, user_id: &str, period_end: DateTime<chrono::Utc>) -> sqlx::Result<bool> {
    if user_id.is_empty() {
        return Ok(false);
    }
    let mut tx = state.db.begin().await?;
    let current: Option<Option<String>> =
        sqlx::query_scalar("SELECT expire_at FROM users WHERE id = $1 FOR UPDATE").bind(user_id).fetch_optional(&mut *tx).await?;
    let Some(current) = current else { return Ok(false) };
    if current.as_deref().and_then(crate::time::parse).is_some_and(|e| e >= period_end) {
        return Ok(false);
    }
    sqlx::query("UPDATE users SET expire_at = $2 WHERE id = $1").bind(user_id).bind(crate::time::format(period_end)).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(true)
}
