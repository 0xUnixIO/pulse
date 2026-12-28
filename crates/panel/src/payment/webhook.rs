//! Stripe 回调事件：付款后开通新用户或给已有用户续费、订阅自动续费、订阅取消后停用。
//!
//! 每个事件在一个事务里处理完：先 `FOR UPDATE` 锁住订单行再看状态，同一事件重投或并发投递时，
//! 后到的会等前一个提交，然后看到订单已处理而跳过。中途出错整体回滚（订单仍是待付款），
//! 接口回 500 让 Stripe 稍后重投，不会出现订单已标记付款、用户却没开通的情况。

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{Connection, PgConnection};

use super::model::{ORDER_EXPIRED, ORDER_PENDING, Order, Plan};
use super::{check_quantity, expire_after, new_username, placeholder_username};
use crate::domain::periods::{self, Purchase};
use crate::domain::split_ids;
use crate::domain::users::{self, CreateError, NewUser};
use crate::http::auth::random_hex;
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
    let (plan, bought) = order_plan(&mut tx, &order).await?;
    let now = Utc::now();
    let customer = id_of(&sess["customer"]);
    let user_id = if order.user_id.is_empty() {
        provision(&mut tx, &order, &plan, bought, customer, now).await?
    } else {
        renew(&mut tx, &order.user_id, bought, Some(&plan.id), now).await?;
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

/// 订单的套餐和买的期数。套餐被删等情况报错，让 Stripe 稍后重投。
async fn order_plan(tx: &mut PgConnection, order: &Order) -> Result<(Plan, Purchase), Error> {
    let plan = Plan::get(tx, &order.plan_id).await?;
    let plan = plan.ok_or_else(|| Error::Fulfill(format!("order {}: plan {} not found", order.id, order.plan_id)))?;
    // 负数按 0（不限流量、永久）算
    let bought = Purchase { traffic: plan.traffic_limit.max(0), days: plan.duration_days.max(0), count: order.units() };
    check_quantity(bought.traffic, bought.days, bought.count).map_err(|e| Error::Fulfill(format!("order {}: {e}", order.id)))?;
    Ok((plan, bought))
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

/// 新用户：第一期马上开始，多买的排在后面。用户名是下单时定好的（在订单的占位邮箱里，Stripe 后台显示的也是它）；万一重名加随机后缀再试，最多 3 次。
async fn provision(tx: &mut PgConnection, order: &Order, plan: &Plan, bought: Purchase, customer: &str, now: DateTime<Utc>) -> Result<String, Error> {
    let base = placeholder_username(&order.email).map(str::to_string).unwrap_or_else(new_username);
    // 永久的不分期，流量一次发完
    let (granted, queued) = if bought.days == 0 { (bought.traffic * bought.count, 0) } else { (bought.traffic, bought.count - 1) };
    for attempt in 0..3 {
        let new = NewUser {
            username: if attempt == 0 { base.clone() } else { format!("{base}-{}", random_hex(2)) },
            expire_at: expire_after(now, bought.days * bought.count),
            traffic_limit: granted,
            plan_traffic_limit: granted,
            stripe_customer_id: customer.to_string(),
            current_plan_id: plan.id.clone(),
            ..Default::default()
        };
        // 唯一约束冲突会让整个事务失效，所以每次尝试放在保存点里，冲突只回滚这一步
        let mut sp = tx.begin().await?;
        match users::create(&mut *sp, new).await {
            Ok(u) => {
                periods::append(&mut sp, &u.id, bought.traffic, bought.days, queued).await?;
                sp.commit().await?;
                return Ok(u.id);
            }
            Err(CreateError::UsernameTaken) => sp.rollback().await?,
            Err(CreateError::Db(e)) => return Err(e.into()),
        }
    }
    Err(Error::Fulfill(format!("order {}: username {base} still taken after retries", order.id)))
}

/// 给已有用户续费，规则见 [`periods::purchase`]。`plan_id` 有值（商店购买）时改用户的套餐；订阅自动续费是同一套餐，不改。
async fn renew(tx: &mut PgConnection, user_id: &str, bought: Purchase, plan_id: Option<&str>, now: DateTime<Utc>) -> Result<(), Error> {
    if !periods::purchase(tx, user_id, bought, plan_id, now).await? {
        return Err(Error::Fulfill(format!("user {user_id} not found")));
    }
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
    let (_, bought) = order_plan(&mut tx, &order).await?;
    renew(&mut tx, &order.user_id, bought, None, Utc::now()).await?;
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
