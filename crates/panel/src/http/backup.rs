//! 数据库备份设置、立即备份、备份列表、还原（`/v1/settings/backup*`）。
//! Secret Key 只写不读，GET 不返回。

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::backup::{self, Config, keys};
use crate::error::{ApiError, ApiResult};
use crate::http::JsonBody;
use crate::model::settings;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/settings/backup", get(get_settings).put(put_settings))
        .route("/v1/settings/backup/run", post(run))
        .route("/v1/settings/backup/list", get(list))
        .route("/v1/settings/backup/restore", post(restore))
}

pub fn public_routes() -> Router<AppState> {
    Router::new()
}

/// 备份、还原失败：与 Go 一样 500 并带原因（原因里没有凭据）。
fn failed(what: &str, msg: String) -> Response {
    tracing::warn!("{what}失败: {msg}");
    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": msg }))).into_response()
}

async fn get_settings(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let get = |k: &'static str| settings::get_or_empty(&state.db, k);
    Ok(Json(json!({
        "account_id": get(keys::ACCOUNT_ID).await?,
        "access_key_id": get(keys::ACCESS_KEY_ID).await?,
        "bucket_name": get(keys::BUCKET).await?,
        "interval_hours": get(keys::INTERVAL_HOURS).await?,
        "last_at": get(keys::LAST_AT).await?,
        "keep_count": get(keys::KEEP_COUNT).await?,
    })))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SettingsBody {
    account_id: String,
    access_key_id: String,
    secret_key: String,
    bucket_name: String,
    interval_hours: String,
    keep_count: String,
}

/// 空或非负整数。
fn check_count(v: &str, field: &str) -> ApiResult<()> {
    if v.is_empty() || v.parse::<u32>().is_ok() { Ok(()) } else { Err(ApiError::bad(format!("{field} 必须是非负整数"))) }
}

async fn put_settings(State(state): State<AppState>, JsonBody(b): JsonBody<SettingsBody>) -> ApiResult<Json<Value>> {
    let (account_id, bucket) = (b.account_id.trim(), b.bucket_name.trim());
    let (interval, keep) = (b.interval_hours.trim(), b.keep_count.trim());
    backup::check_account_id(account_id).map_err(ApiError::bad)?;
    backup::check_bucket_name(bucket).map_err(ApiError::bad)?;
    check_count(interval, "interval_hours")?;
    check_count(keep, "keep_count")?;

    let mut tx = state.db.begin().await?;
    for (k, v) in [
        (keys::ACCOUNT_ID, account_id),
        (keys::ACCESS_KEY_ID, b.access_key_id.trim()),
        (keys::BUCKET, bucket),
        (keys::INTERVAL_HOURS, interval),
        (keys::KEEP_COUNT, keep),
    ] {
        settings::set(&mut *tx, k, v).await?;
    }
    // 留空表示不改
    if !b.secret_key.trim().is_empty() {
        settings::set(&mut *tx, keys::SECRET_KEY, b.secret_key.trim()).await?;
    }
    tx.commit().await?;
    Ok(Json(json!({ "saved": true })))
}

async fn run(State(state): State<AppState>) -> ApiResult<Response> {
    // Go 在没配置时什么也不做却回成功，这里明确报错。
    match backup::run(&state.db).await {
        Ok(Some(_)) => {}
        Ok(None) => return Err(ApiError::bad("R2 未配置")),
        Err(e) => return Ok(failed("备份", e)),
    }
    let last_at = settings::get_or_empty(&state.db, keys::LAST_AT).await?;
    Ok(Json(json!({ "ok": true, "last_at": last_at })).into_response())
}

async fn configured(state: &AppState) -> ApiResult<Config> {
    let cfg = Config::load(&state.db).await?;
    if cfg.valid() { Ok(cfg) } else { Err(ApiError::bad("R2 未配置")) }
}

async fn list(State(state): State<AppState>) -> ApiResult<Response> {
    let cfg = configured(&state).await?;
    Ok(match backup::list(&cfg).await {
        Ok(backups) => Json(json!({ "backups": backups })).into_response(),
        Err(e) => failed("列出备份", e),
    })
}

#[derive(Deserialize)]
struct RestoreBody {
    #[serde(default)]
    key: String,
}

async fn restore(State(state): State<AppState>, body: Result<JsonBody<RestoreBody>, ApiError>) -> ApiResult<Response> {
    let key = body.map(|JsonBody(b)| b.key).unwrap_or_default();
    if key.is_empty() {
        return Err(ApiError::bad("缺少 key 参数"));
    }
    backup::check_key(&key).map_err(ApiError::bad)?;
    let cfg = configured(&state).await?;
    match backup::restore_from_r2(&state.db, &cfg, &key).await {
        Ok(tables) => {
            tracing::info!(key, tables, "已从备份还原数据库");
            // 用户、入站、节点都可能变了
            state.nodes_changed();
            Ok(Json(json!({ "ok": true })).into_response())
        }
        Err(e) => Ok(failed("还原", e)),
    }
}
