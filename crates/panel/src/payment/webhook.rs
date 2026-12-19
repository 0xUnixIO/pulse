//! Stripe 回调事件：付款后开通新用户或给已有用户续费、订阅自动续费、订阅取消后停用。
//!
//! 每个事件在一个事务里处理完：先 `FOR UPDATE` 锁住订单行再看状态，同一事件重投或并发投递时，
//! 后到的会等前一个提交，然后看到订单已处理而跳过。中途出错整体回滚（订单仍是待付款），
//! 接口回 500 让 Stripe 稍后重投，不会出现订单已标记付款、用户却没开通的情况。

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{Connection, PgConnection};

use super::model::{ORDER_EXPIRED, ORDER_PENDING, Order, Plan};
use super::{Grant, expire_after, new_username, placeholder_username, renewal_times, scale_plan};
use crate::domain::split_ids;
use crate::domain::users::{self, CreateError, NewUser};
use crate::http::auth::random_hex;
use crate::model::user::RESET_NO;
use crate::state::AppState;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    /// 数据不对，暂时无法开通（如套餐被删）：回 500 让 Stripe 重投，管理员修好后自动补上。
    #[error("{0}")]
    Fulfill(String),
}

/// 处理一个已验签的事件。不认识的事件类型直接忽略。
pub async fn handle(state: &AppState, event: &Value) -> Result<(), Error> {
    let obj = &event["data"]["object"];
    match event["type"].as_str().unwrap_or("") {
        "checkout.session.completed" | "checkout.session.async_payment_succeeded" => checkout_completed(state, obj).await,
        "invoice.paid" => invoice_paid(state, obj).await,
        "customer.subscription.deleted" => subscription_deleted(state, obj).await,
        _ => Ok(()),
    }
}

/// 对象里引用其他对象的字段：未展开时是 id 字符串，展开时是带 id 的对象。
fn id_of(v: &Value) -> &str {
    v.as_str().or_else(|| v["id"].as_str()).unwrap_or("")
}

async fn checkout_completed(state: &AppState, sess: &Value) -> Result<(), Error> {
    let session_id = id_of(sess);
    // 延迟到账的支付方式先发 completed（unpaid），到账后再发 async_payment_succeeded，那时才开通
    if sess["payment_status"].as_str() == Some("unpaid") {
        tracing::info!(session = session_id, "Checkout 已完成但尚未到账，等到账后再开通");
        return Ok(());
    }
    let mut tx = state.db.begin().await?;
    let Some(order) = lock_order(&mut tx, session_id, sess["metadata"]["order_id"].as_str().unwrap_or("")).await? else {
        tracing::warn!(session = session_id, "Stripe 回调找不到对应订单，忽略");
        return Ok(());
    };
    if order.status != ORDER_PENDING && order.status != ORDER_EXPIRED {
        // 已开通过：重投或并发投递
        return Ok(());
    }
    if order.status == ORDER_EXPIRED {
        tracing::warn!(order = %order.id, "订单已标为过期，但 Stripe 确认已付款，照常开通");
    }
    let (plan, grant) = order_plan(&mut tx, &order).await?;
    let now = Utc::now();
    let customer = id_of(&sess["customer"]);
    let user_id = if order.user_id.is_empty() {
        provision(&mut tx, &order, &plan, grant, customer, now).await?
    } else {
        renew(&mut tx, &order.user_id, &plan, grant, now, true).await?;
        order.user_id.clone()
    };
    crate::domain::groups::add_member(&mut tx, &user_id, &split_ids(&plan.user_group_ids)).await?;
    sqlx::query(
        "UPDATE orders SET status = 'paid', paid_at = $2, user_id = $3,
            stripe_session_id = CASE WHEN $4 = '' THEN stripe_session_id ELSE $4 END,
            stripe_customer_id = CASE WHEN $5 = '' THEN stripe_customer_id ELSE $5 END,
            stripe_subscription_id = CASE WHEN $6 = '' THEN stripe_subscription_id ELSE $6 END
         WHERE id = $1",
    )
    .bind(&order.id)
    .bind(crate::time::format(now))
    .bind(&user_id)
    .bind(session_id)
    .bind(customer)
    .bind(id_of(&sess["subscription"]))
    .execute(&mut *tx)
    .await?;
    // 库存只在不超限时累加；超卖（结账时还有货、付款时已售罄）只记日志，钱已经收了，照常开通
    let counted = sqlx::query(
        "UPDATE plans SET stock_sold = COALESCE(stock_sold, 0) + $2
         WHERE id = $1 AND (COALESCE(stock_limit, -1) = -1 OR COALESCE(stock_sold, 0) + $2 <= stock_limit)",
    )
    .bind(&plan.id)
    .bind(order.units())
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if counted == 0 {
        tracing::warn!(plan = %plan.id, quantity = order.units(), order = %order.id, "套餐库存已不足，本单未计入已售");
    }
    tx.commit().await?;
    state.nodes_changed();
    tracing::info!(order = %order.id, user = %user_id, renewal = !order.user_id.is_empty(), "Stripe 订单已开通");
    Ok(())
}

/// 订单的套餐和按份数折算后的权益。套餐被删等情况报错，让 Stripe 稍后重投。
async fn order_plan(tx: &mut PgConnection, order: &Order) -> Result<(Plan, Grant), Error> {
    let plan = Plan::get(tx, &order.plan_id).await?;
    let plan = plan.ok_or_else(|| Error::Fulfill(format!("order {}: plan {} not found", order.id, order.plan_id)))?;
    let grant = scale_plan(plan.traffic_limit, plan.duration_days, order.units()).map_err(|e| Error::Fulfill(format!("order {}: {e}", order.id)))?;
    Ok((plan, grant))
}

/// 按会话 id 找订单并锁行；会话 id 当初没写进去时，用 metadata 里的订单 id。
async fn lock_order(tx: &mut PgConnection, session_id: &str, order_id: &str) -> sqlx::Result<Option<Order>> {
    if !session_id.is_empty() {
        let found = Order::select_one(&mut *tx, "stripe_session_id = $1 ORDER BY created_at LIMIT 1 FOR UPDATE", session_id).await?;
        if found.is_some() {
            return Ok(found);
        }
    }
    if order_id.is_empty() {
        return Ok(None);
    }
    Order::select_one(&mut *tx, "id = $1 FOR UPDATE", order_id).await
}

/// 新用户：用户名是下单时定好的（在订单的占位邮箱里，Stripe 后台显示的也是它）；万一重名加随机后缀再试，最多 3 次。
async fn provision(tx: &mut PgConnection, order: &Order, plan: &Plan, grant: Grant, customer: &str, now: DateTime<Utc>) -> Result<String, Error> {
    let base = placeholder_username(&order.email).map(str::to_string).unwrap_or_else(new_username);
    for attempt in 0..3 {
        let new = NewUser {
            username: if attempt == 0 { base.clone() } else { format!("{base}-{}", random_hex(2)) },
            expire_at: expire_after(now, grant.duration_days),
            data_limit_reset_strategy: plan.data_limit_reset_strategy.clone(),
            traffic_limit: grant.traffic_limit,
            plan_traffic_limit: grant.traffic_limit,
            stripe_customer_id: customer.to_string(),
            current_plan_id: plan.id.clone(),
            ..Default::default()
        };
        // 唯一约束冲突会让整个事务失效，所以每次尝试放在保存点里，冲突只回滚这一步
        let mut sp = tx.begin().await?;
        match users::create(&mut *sp, new).await {
            Ok(u) => {
                sp.commit().await?;
                return Ok(u.id);
            }
            Err(CreateError::UsernameTaken) => sp.rollback().await?,
            Err(CreateError::Db(e)) => return Err(e.into()),
        }
    }
    Err(Error::Fulfill(format!("order {}: username {base} still taken after retries", order.id)))
}

/// 续费（与 Go 的 `renewExistingUser` 相同的规则）：
/// - 到期时间见 [`renewal_times`]；流量周期从同一个起点重新算；
/// - 剩余流量（额度减已用，不小于 0）加到新套餐额度上；新套餐不限流量时额度清零（不限）；
/// - 已用流量清零，按天用量明细删掉（与重置流量相同），状态恢复为正常。
///
/// `set_plan` 为真时（商店购买）同时改用户的套餐和重置周期；订阅自动续费是同一套餐，不改。
/// 只用针对性的 UPDATE，并先锁住用户行，期间的用量入账会排在本事务之后。
async fn renew(tx: &mut PgConnection, user_id: &str, plan: &Plan, grant: Grant, now: DateTime<Utc>, set_plan: bool) -> Result<(), Error> {
    let current: Option<Option<String>> =
        sqlx::query_scalar("SELECT expire_at FROM users WHERE id = $1 FOR UPDATE").bind(user_id).fetch_optional(&mut *tx).await?;
    let Some(current) = current else {
        return Err(Error::Fulfill(format!("user {user_id} not found")));
    };
    let (expire_at, anchor) = renewal_times(current.as_deref().and_then(crate::time::parse), grant.duration_days, now);
    let strategy = if plan.data_limit_reset_strategy.is_empty() { RESET_NO } else { plan.data_limit_reset_strategy.as_str() };
    sqlx::query(
        "UPDATE users SET expire_at = $2, plan_traffic_limit_bytes = $3, status = 'active',
            traffic_limit_bytes = CASE WHEN $3 = 0 THEN 0 ELSE GREATEST(COALESCE(traffic_limit_bytes, 0)
                - (SELECT COALESCE(SUM(d.billed_up + d.billed_down), 0) FROM usage_daily d WHERE d.user_id = users.id), 0) + $3 END,
            data_limit_reset_strategy = CASE WHEN $4 THEN $5 ELSE data_limit_reset_strategy END,
            current_plan_id = CASE WHEN $4 THEN $6 ELSE current_plan_id END
         WHERE id = $1",
    )
    .bind(user_id)
    .bind(expire_at.map(crate::time::format))
    .bind(grant.traffic_limit)
    .bind(set_plan)
    .bind(strategy)
    .bind(&plan.id)
    .execute(&mut *tx)
    .await?;
    users::reset_traffic(tx, user_id, anchor).await?;
    Ok(())
}

/// 订阅的 id：旧 API 版本在 `subscription`，2025-03 起的版本移到了 `parent.subscription_details.subscription`。
fn invoice_subscription(inv: &Value) -> &str {
    let top = id_of(&inv["subscription"]);
    if top.is_empty() { id_of(&inv["parent"]["subscription_details"]["subscription"]) } else { top }
}

/// 订阅按周期扣款成功：给订单对应的用户续一期。用订单上的 last_invoice_id 去重。
async fn invoice_paid(state: &AppState, inv: &Value) -> Result<(), Error> {
    let invoice_id = id_of(inv);
    let sub_id = invoice_subscription(inv);
    // 首期由 checkout.session.completed 开通，这里跳过免得续两次
    if sub_id.is_empty() || inv["billing_reason"].as_str() == Some("subscription_create") {
        return Ok(());
    }
    if invoice_id.is_empty() {
        tracing::warn!(subscription = sub_id, "invoice.paid 没有 invoice id，无法去重，忽略");
        return Ok(());
    }
    let mut tx = state.db.begin().await?;
    let Some(order) = Order::select_one(&mut *tx, "stripe_subscription_id = $1 ORDER BY created_at LIMIT 1 FOR UPDATE", sub_id).await? else {
        tracing::warn!(subscription = sub_id, invoice = invoice_id, "invoice.paid 找不到对应订单，忽略");
        return Ok(());
    };
    if order.user_id.is_empty() {
        return Ok(());
    }
    if order.last_invoice_id == invoice_id {
        tracing::info!(invoice = invoice_id, order = %order.id, "invoice 已处理过，跳过");
        return Ok(());
    }
    sqlx::query("UPDATE orders SET last_invoice_id = $2 WHERE id = $1").bind(&order.id).bind(invoice_id).execute(&mut *tx).await?;
    let (plan, grant) = order_plan(&mut tx, &order).await?;
    renew(&mut tx, &order.user_id, &plan, grant, Utc::now(), false).await?;
    tx.commit().await?;
    state.nodes_changed();
    tracing::info!(invoice = invoice_id, order = %order.id, user = %order.user_id, "订阅续费已生效");
    Ok(())
}

/// 订阅结束：停用对应用户，除非他还有别的已付款订阅。
async fn subscription_deleted(state: &AppState, sub: &Value) -> Result<(), Error> {
    let sub_id = id_of(sub);
    if sub_id.is_empty() {
        return Ok(());
    }
    let user_id: Option<String> = sqlx::query_scalar("SELECT COALESCE(user_id, '') FROM orders WHERE stripe_subscription_id = $1 ORDER BY created_at LIMIT 1")
        .bind(sub_id)
        .fetch_optional(&state.db)
        .await?;
    let Some(user_id) = user_id.filter(|u| !u.is_empty()) else { return Ok(()) };
    let n = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE users SET status = 'disabled' WHERE id = $1 AND COALESCE(status, '') <> 'disabled' AND {NO_OTHER_PAID_SUBSCRIPTION}"
    )))
    .bind(&user_id)
    .bind(sub_id)
    .execute(&state.db)
    .await?
    .rows_affected();
    if n > 0 {
        state.nodes_changed();
        tracing::info!(user = %user_id, subscription = sub_id, "订阅已结束，用户已停用");
    }
    Ok(())
}

/// `$1` 用户没有除 `$2` 之外的已付款订阅订单（用户换了订阅后，旧订阅结束不应停用他）。
pub(crate) const NO_OTHER_PAID_SUBSCRIPTION: &str = "NOT EXISTS (SELECT 1 FROM orders o WHERE o.user_id = $1 AND o.status = 'paid'
    AND COALESCE(o.stripe_subscription_id, '') NOT IN ('', $2))";
