//! 管理后台的计费：套餐增删改查、订单列表、商店和 Stripe 设置、Stripe 价格列表。

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::domain::split_ids;
use crate::error::{ApiError, ApiResult};
use crate::http::JsonBody;
use crate::model::settings;
use crate::payment::model::{Order, Plan};
use crate::payment::stripe::Stripe;
use crate::payment::{self, MASK, mask_secret};
use crate::state::AppState;

/// 管理后台接口（要管理员登录）。
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/plans", get(list_plans).post(create_plan))
        .route("/v1/plans/{id}", get(get_plan).put(update_plan).delete(delete_plan))
        .route("/v1/orders", get(list_orders))
        .route("/v1/settings/shop", get(get_shop_settings).put(put_shop_settings))
        .route("/v1/settings/stripe", get(get_stripe_settings).put(put_stripe_settings))
        .route("/v1/settings/stripe/prices", get(stripe_prices))
}

/// 公开接口（不要管理员登录）。
pub fn public_routes() -> Router<AppState> {
    Router::new()
}

/// 前端提交的套餐。缺的字段取零值（与 Go 解码进结构体相同）。
#[derive(Deserialize, Default)]
#[serde(default)]
struct PlanBody {
    name: String,
    description: String,
    #[serde(rename = "type")]
    kind: String,
    price_cents: i64,
    currency: String,
    stripe_price_id: String,
    traffic_limit: i64,
    duration_days: i64,
    user_group_ids: String,
    sort_order: i64,
    enabled: bool,
    stock_limit: i64,
    /// 前端不传：编辑时保留已售数量。
    stock_sold: Option<i64>,
}

impl PlanBody {
    fn parse(body: &[u8]) -> ApiResult<Self> {
        let mut p: Self = serde_json::from_slice(body).map_err(|_| ApiError::bad("invalid json body"))?;
        if p.name.trim().is_empty() {
            return Err(ApiError::bad("name is required"));
        }
        // 与 Go 存库时的默认值相同
        if p.currency.is_empty() {
            p.currency = "usd".into();
        }
        Ok(p)
    }

    /// 限量 0 且一份没卖时视为不限量（-1）。
    fn stock_limit(&self, sold: i64) -> i64 {
        if self.stock_limit == 0 && sold == 0 { -1 } else { self.stock_limit }
    }
}

/// 新建或编辑套餐；编辑时不改创建时间。
const UPSERT_PLAN: &str = "INSERT INTO plans (id, name, description, type, price_cents, currency, stripe_price_id, traffic_limit,
        duration_days, user_group_ids, sort_order, enabled, stock_limit, stock_sold, created_at)
    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)
    ON CONFLICT (id) DO UPDATE SET name = excluded.name, description = excluded.description, type = excluded.type,
        price_cents = excluded.price_cents, currency = excluded.currency, stripe_price_id = excluded.stripe_price_id,
        traffic_limit = excluded.traffic_limit, duration_days = excluded.duration_days,
        user_group_ids = excluded.user_group_ids,
        sort_order = excluded.sort_order, enabled = excluded.enabled, stock_limit = excluded.stock_limit,
        stock_sold = excluded.stock_sold";

async fn save_plan(state: &AppState, id: &str, p: &PlanBody, sold: i64, created_at: &str) -> ApiResult<Plan> {
    // 线路只从用户组来：上架的套餐至少要有一个还在的组，否则新用户付了款没有节点
    if p.enabled {
        let has_group: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM user_groups WHERE id = ANY($1))").bind(split_ids(&p.user_group_ids)).fetch_one(&state.db).await?;
        if !has_group {
            return Err(ApiError::bad("enabled plan needs a user group"));
        }
    }
    sqlx::query(UPSERT_PLAN)
        .bind(id)
        .bind(p.name.trim())
        .bind(&p.description)
        .bind(&p.kind)
        .bind(p.price_cents)
        .bind(&p.currency)
        .bind(&p.stripe_price_id)
        .bind(p.traffic_limit)
        .bind(p.duration_days)
        .bind(&p.user_group_ids)
        .bind(p.sort_order)
        .bind(i64::from(p.enabled))
        .bind(p.stock_limit(sold))
        .bind(sold)
        .bind(created_at)
        .execute(&state.db)
        .await?;
    Plan::get(&state.db, id).await?.ok_or_else(|| ApiError::internal("plan vanished after save"))
}

async fn list_plans(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let plans = Plan::select(&state.db, "TRUE ORDER BY sort_order, id", &[]).await?;
    Ok(Json(json!({ "plans": plans })))
}

async fn create_plan(State(state): State<AppState>, body: axum::body::Bytes) -> ApiResult<Response> {
    let p = PlanBody::parse(&body)?;
    let plan = save_plan(&state, &crate::ids::next_string(), &p, p.stock_sold.unwrap_or(0), &crate::time::now()).await?;
    Ok((StatusCode::CREATED, Json(plan)).into_response())
}

async fn get_plan(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Plan>> {
    Plan::get(&state.db, &id).await?.map(Json).ok_or_else(|| ApiError::not_found("plan not found"))
}

/// 编辑套餐。已售数量和创建时间沿用原值（Go 会把它们清零/改成当前时间）。
async fn update_plan(State(state): State<AppState>, Path(id): Path<String>, body: axum::body::Bytes) -> ApiResult<Json<Plan>> {
    let existing = Plan::get(&state.db, &id).await?.ok_or_else(|| ApiError::not_found("plan not found"))?;
    let p = PlanBody::parse(&body)?;
    let sold = p.stock_sold.unwrap_or(existing.stock_sold);
    let created_at = crate::time::format(*existing.created_at);
    Ok(Json(save_plan(&state, &id, &p, sold, &created_at).await?))
}

async fn delete_plan(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    // 还能付款的订单、还在续费的订阅，之后的 Stripe 回调要按套餐开通；套餐删了就开通不了，只能下架。
    // 结账页过期的订单由定时任务改成 expired，不挡删除。
    let busy: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM orders WHERE plan_id = $1
           AND (status = 'pending' OR (status = 'paid' AND COALESCE(stripe_subscription_id, '') <> ''))",
    )
    .bind(&id)
    .fetch_one(&state.db)
    .await?;
    if busy > 0 {
        return Err(ApiError::Conflict("plan has pending orders or active subscriptions".into()));
    }
    let n = sqlx::query("DELETE FROM plans WHERE id = $1").bind(&id).execute(&state.db).await?.rows_affected();
    if n == 0 {
        return Err(ApiError::not_found("plan not found"));
    }
    Ok(Json(json!({ "deleted": true })))
}

/// 全部订单，新的在前。
async fn list_orders(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let orders = Order::select(&state.db, "TRUE ORDER BY created_at DESC", &[]).await?;
    Ok(Json(json!({ "orders": orders })))
}

async fn get_shop_settings(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let base_url = settings::get_or_empty(&state.db, payment::SETTING_BASE_URL).await?;
    Ok(Json(json!({ "base_url": base_url, "renewal_only": payment::renewal_only(&state.db).await? })))
}

#[derive(Deserialize)]
struct ShopSettings {
    base_url: Option<String>,
    renewal_only: Option<bool>,
}

/// 只改传了的字段（前端分别保存地址和“仅续费”开关）。
async fn put_shop_settings(State(state): State<AppState>, JsonBody(body): JsonBody<ShopSettings>) -> ApiResult<Json<Value>> {
    if let Some(url) = &body.base_url {
        settings::set(&state.db, payment::SETTING_BASE_URL, url).await?;
    }
    if let Some(on) = body.renewal_only {
        settings::set(&state.db, payment::SETTING_RENEWAL_ONLY, if on { "true" } else { "false" }).await?;
    }
    Ok(Json(json!({ "saved": true })))
}

/// Stripe 设置（只有正式环境）。密钥打码后返回（只露前缀和末 4 位）。
async fn get_stripe_settings(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    Ok(Json(json!({
        "secret_key": masked_setting(&state, payment::SETTING_SECRET_KEY).await?,
        "webhook_secret": masked_setting(&state, payment::SETTING_WEBHOOK_SECRET).await?,
    })))
}

async fn masked_setting(state: &AppState, key: &str) -> ApiResult<String> {
    Ok(mask_secret(&settings::get_or_empty(&state.db, key).await?))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct StripeSettings {
    secret_key: String,
    webhook_secret: String,
}

/// 保存 Stripe 设置：空值和原样传回的打码值表示不改（与 Go 一样不能用它清空密钥）。
async fn put_stripe_settings(State(state): State<AppState>, JsonBody(body): JsonBody<StripeSettings>) -> ApiResult<Json<Value>> {
    let pairs = [(payment::SETTING_SECRET_KEY, &body.secret_key), (payment::SETTING_WEBHOOK_SECRET, &body.webhook_secret)];
    for (key, value) in pairs {
        let value = value.trim();
        if value.is_empty() || value.contains(MASK) {
            continue;
        }
        settings::set(&state.db, key, value).await?;
    }
    Ok(Json(json!({ "saved": true })))
}

/// Stripe 账号里的价格，供编辑套餐时选择。
async fn stripe_prices(State(state): State<AppState>) -> ApiResult<Response> {
    let Some(key) = payment::secret_key(&state).await? else {
        return Err(ApiError::Unavailable("stripe not configured".into()));
    };
    match Stripe::new(key).list_prices().await {
        Ok(prices) => Ok(Json(json!({ "prices": prices })).into_response()),
        Err(e) => Ok((StatusCode::BAD_GATEWAY, Json(json!({ "error": e.to_string() }))).into_response()),
    }
}
