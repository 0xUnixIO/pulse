//! 公开商店：套餐列表、下单跳转 Stripe、付款后查订单，以及 Stripe 回调 `/webhook/stripe`。

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{TimeDelta, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{ApiError, ApiResult};
use crate::http::ClientIp;
use crate::model::{User, settings};
use crate::payment::model::{Order, Plan, TYPE_SUBSCRIPTION};
use crate::payment::stripe::{CheckoutParams, Stripe};
use crate::payment::{self, MAX_QUANTITY};
use crate::state::AppState;

/// 付款后多久内还能凭会话 id 查到订阅链接，过后不再暴露令牌。
const ORDER_INFO_TTL: TimeDelta = TimeDelta::minutes(15);
/// 每个 IP 每分钟最多下几单。
const CHECKOUT_LIMIT: usize = 5;
const CHECKOUT_WINDOW: Duration = Duration::from_secs(60);
/// 订单金额上限（Go 存 int32）。
const MAX_AMOUNT_CENTS: i64 = i32::MAX as i64;

/// 管理后台接口（要管理员登录）。
pub fn routes() -> Router<AppState> {
    Router::new()
}

/// 公开接口（不要管理员登录）。
pub fn public_routes() -> Router<AppState> {
    Router::new()
        .route("/shop/plans", get(list_plans))
        .route("/shop/checkout", post(checkout))
        .route("/v1/shop/order-info", get(order_info))
        .route("/webhook/stripe", post(stripe_webhook))
}

/// 商店页用到的套餐字段（不对外暴露 Stripe 价格 id、用户组等）。
#[derive(Serialize)]
struct PublicPlan {
    id: String,
    name: String,
    description: String,
    #[serde(rename = "type")]
    kind: String,
    price_cents: i64,
    currency: String,
    traffic_limit: i64,
    duration_days: i64,
    stock_limit: i64,
    stock_sold: i64,
}

async fn list_plans(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let plans = Plan::select(&state.db, "COALESCE(enabled, 0) <> 0 ORDER BY sort_order, id", &[]).await?;
    let plans: Vec<PublicPlan> = plans
        .into_iter()
        .map(|p| PublicPlan {
            id: p.id,
            name: p.name,
            description: p.description,
            kind: p.kind,
            price_cents: p.price_cents,
            currency: p.currency,
            traffic_limit: p.traffic_limit,
            duration_days: p.duration_days,
            stock_limit: p.stock_limit,
            stock_sold: p.stock_sold,
        })
        .collect();
    Ok(Json(json!({ "plans": plans, "renewal_only": payment::renewal_only(&state.db).await? })))
}

/// 按 IP 的滑动窗口限流。进程内只有一个面板实例，用全局表即可。
fn checkout_allowed(ip: IpAddr) -> bool {
    static HITS: LazyLock<Mutex<HashMap<IpAddr, VecDeque<Instant>>>> = LazyLock::new(Default::default);
    let now = Instant::now();
    let mut hits = HITS.lock();
    if hits.len() > 10_000 {
        hits.retain(|_, q| q.back().is_some_and(|t| now.duration_since(*t) < CHECKOUT_WINDOW));
    }
    let q = hits.entry(ip).or_default();
    while q.front().is_some_and(|t| now.duration_since(*t) >= CHECKOUT_WINDOW) {
        q.pop_front();
    }
    if q.len() >= CHECKOUT_LIMIT {
        return false;
    }
    q.push_back(now);
    true
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct CheckoutRequest {
    plan_id: String,
    sub_token: String,
    quantity: Option<i64>,
}

fn unprocessable(msg: impl Into<String>) -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({ "error": msg.into() }))).into_response()
}

/// 站点对外地址：后台设置的商店地址优先，否则按请求的 Host 推断（前面有 HTTPS 入口时看 X-Forwarded-Proto）。
async fn public_base(state: &AppState, headers: &HeaderMap) -> sqlx::Result<String> {
    let configured = settings::get_or_empty(&state.db, payment::SETTING_BASE_URL).await?;
    let configured = configured.trim().trim_end_matches('/');
    if !configured.is_empty() {
        return Ok(configured.to_string());
    }
    let header = |name| headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("");
    let scheme = if header("x-forwarded-proto") == "https" { "https" } else { "http" };
    let host = match header(header::HOST.as_str()) {
        "" => "localhost",
        h => h,
    };
    Ok(format!("{scheme}://{host}"))
}

/// 下单：先落库待付款订单，再到 Stripe 建 Checkout，返回付款页地址。
/// 订单先入库，Stripe 那边建好了而我们没记下订单的情况就不会发生（否则付了款也开通不了）。
async fn checkout(State(state): State<AppState>, ClientIp(ip): ClientIp, headers: HeaderMap, body: axum::body::Bytes) -> ApiResult<Response> {
    if !checkout_allowed(ip) {
        return Err(ApiError::TooManyRequests("too many requests, please try again later".into()));
    }
    let Some(key) = payment::secret_key(&state).await? else {
        return Err(ApiError::Unavailable("payment not configured".into()));
    };
    let req: CheckoutRequest = serde_json::from_slice(&body).map_err(|_| ApiError::bad("invalid json"))?;
    let sub_token = payment::extract_sub_token(&req.sub_token);
    let quantity = req.quantity.unwrap_or(1);
    if req.plan_id.is_empty() {
        return Err(ApiError::bad("plan_id is required"));
    }
    if !(1..=MAX_QUANTITY).contains(&quantity) {
        return Err(ApiError::bad(format!("quantity must be between 1 and {MAX_QUANTITY}")));
    }
    let plan = Plan::get(&state.db, &req.plan_id).await?.ok_or_else(|| ApiError::not_found("plan not found"))?;
    if !plan.enabled {
        return Err(ApiError::bad("plan is not available"));
    }
    if let Some(remaining) = plan.stock_remaining() {
        if remaining <= 0 {
            return Err(ApiError::Conflict("该套餐库存已售罄".into()));
        }
        if quantity > remaining {
            return Err(ApiError::Conflict(format!("库存不足，当前仅剩 {remaining} 份")));
        }
    }
    if plan.stripe_price_id.is_empty() {
        return Err(ApiError::bad("plan has no Stripe price configured"));
    }
    payment::check_quantity(plan.traffic_limit, plan.duration_days, quantity).map_err(ApiError::BadRequest)?;
    let amount_cents = plan.price_cents.checked_mul(quantity).filter(|a| (0..=MAX_AMOUNT_CENTS).contains(a));
    let Some(amount_cents) = amount_cents else {
        return Err(ApiError::bad("order amount is out of range"));
    };

    // 填了订阅链接就是给这个用户续费；链接无效时报错，免得用户付了钱却开了个新号
    let user = if sub_token.is_empty() {
        None
    } else {
        Some(User::by_sub_token(&state.db, &sub_token).await?.ok_or_else(|| ApiError::Forbidden("订阅链接无效，未找到对应用户".into()))?)
    };
    let user_id = user.as_ref().map(|u| u.id.clone()).unwrap_or_default();
    if user.is_none() && payment::renewal_only(&state.db).await? {
        return Err(ApiError::Forbidden("当前暂停新用户购买，仅支持已有用户续费".into()));
    }

    let order_id = crate::ids::next_string();
    // 不向用户要邮箱：传给 Stripe 一个邮箱，付款页就不再让用户填。新购在这里就定好用户名，
    // 占位邮箱和 Stripe 的 metadata 都带上它，Stripe 后台一眼能看出是哪个用户付的款
    let username = user.as_ref().map(|u| u.username.clone()).unwrap_or_else(payment::new_username);
    let email = payment::checkout_email(user.as_ref(), &username);
    let currency = if plan.currency.is_empty() { "usd" } else { plan.currency.as_str() };
    let saved = sqlx::query(
        "INSERT INTO orders (id, user_id, plan_id, email, stripe_session_id, stripe_subscription_id, stripe_customer_id, status,
            amount_cents, quantity, currency, created_at, paid_at, last_invoice_id)
         VALUES ($1, $2, $3, $4, '', '', '', 'pending', $5, $6, $7, $8, NULL, '')",
    )
    .bind(&order_id)
    .bind(&user_id)
    .bind(&plan.id)
    .bind(&email)
    .bind(amount_cents)
    .bind(quantity as i32)
    .bind(currency)
    .bind(crate::time::now())
    .execute(&state.db)
    .await;
    if let Err(e) = saved {
        tracing::error!(order = %order_id, "保存订单失败: {e}");
        return Ok(unprocessable("failed to save order"));
    }

    let base = public_base(&state, &headers).await?;
    let success_url = format!("{base}/shop/success?session_id={{CHECKOUT_SESSION_ID}}");
    let cancel_url = format!("{base}/shop");
    let params = CheckoutParams {
        subscription: plan.kind == TYPE_SUBSCRIPTION,
        price_id: &plan.stripe_price_id,
        quantity,
        email: &email,
        username: &username,
        order_id: &order_id,
        plan_id: &plan.id,
        user_id: &user_id,
        success_url: &success_url,
        cancel_url: &cancel_url,
    };
    let session = match Stripe::new(key).create_checkout_session(&params).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(order = %order_id, "创建 Stripe Checkout 失败: {e}");
            // 用户拿不到付款页，这单不会再付款了
            sqlx::query("UPDATE orders SET status = 'failed' WHERE id = $1 AND status = 'pending'").bind(&order_id).execute(&state.db).await?;
            return Ok(unprocessable(e.to_string()));
        }
    };
    // 写不进会话 id 也不要紧：回调会按 metadata 里的订单 id 找到订单
    if let Err(e) = sqlx::query("UPDATE orders SET stripe_session_id = $2 WHERE id = $1").bind(&order_id).bind(&session.id).execute(&state.db).await {
        tracing::warn!(order = %order_id, "记录 Stripe 会话 id 失败: {e}");
    }
    Ok(Json(json!({ "url": session.url })).into_response())
}

#[derive(Deserialize)]
struct OrderInfoQuery {
    #[serde(default)]
    session_id: String,
}

/// Stripe 付款后跳回的成功页查订单。订阅链接只在付款后 15 分钟内给出，防止会话 id 泄露后令牌被拿走。
async fn order_info(State(state): State<AppState>, Query(q): Query<OrderInfoQuery>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    if q.session_id.is_empty() {
        return Err(ApiError::bad("session_id required"));
    }
    let order = Order::select_one(&state.db, "stripe_session_id = $1 ORDER BY created_at LIMIT 1", &q.session_id)
        .await?
        .ok_or_else(|| ApiError::not_found("order not found"))?;
    let mut resp = json!({ "status": order.status });
    let paid_recently = order.paid_at.is_some_and(|t| Utc::now() - t < ORDER_INFO_TTL);
    if !order.user_id.is_empty()
        && paid_recently
        && let Some(user) = User::get(&state.db, &order.user_id).await?.filter(|u| !u.sub_token.is_empty())
    {
        let base = public_base(&state, &headers).await?;
        resp["sub_url"] = json!(format!("{base}/sub/{}", user.sub_token));
        resp["portal_url"] = json!(format!("{base}/user/{}", user.sub_token));
    }
    Ok(Json(resp))
}

/// Stripe 回调。验签失败回 400；处理出错回 500 让 Stripe 重投（处理是幂等的）；其余回 200。
async fn stripe_webhook(State(state): State<AppState>, headers: HeaderMap, body: axum::body::Bytes) -> ApiResult<Response> {
    let invalid = || (StatusCode::BAD_REQUEST, "invalid signature\n").into_response();
    let Some(secret) = payment::webhook_secret(&state).await? else {
        tracing::warn!("收到 Stripe 回调，但没有配置回调密钥");
        return Ok(invalid());
    };
    let sig = headers.get("stripe-signature").and_then(|v| v.to_str().ok()).unwrap_or("");
    let event = match payment::stripe::construct_event(&body, sig, &secret, Utc::now()) {
        Ok(ev) => ev,
        Err(e) => {
            tracing::warn!("Stripe 回调验签失败: {e}");
            return Ok(invalid());
        }
    };
    let (id, kind) = (event["id"].as_str().unwrap_or(""), event["type"].as_str().unwrap_or(""));
    match payment::webhook::handle(&state, &event).await {
        Ok(()) => Ok(StatusCode::OK.into_response()),
        Err(e) => {
            tracing::error!(event = id, kind, "处理 Stripe 回调失败，等待 Stripe 重投: {e}");
            Ok(StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
    }
}
