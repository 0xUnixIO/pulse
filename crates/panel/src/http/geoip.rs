//! MaxMind License Key 设置、GeoIP 库下载、地址查询、全部节点的归属地。

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{ApiError, ApiResult};
use crate::geoip::Info;
use crate::http::JsonBody;
use crate::model::{Node, settings};
use crate::state::AppState;

const KEY: &str = crate::geoip::keys::LICENSE_KEY;
const NOT_READY: &str = "GeoIP 数据库未就绪，请先下载";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/settings/maxmind", get(get_key).put(put_key))
        .route("/v1/system/geoip/download", post(download))
        .route("/v1/system/geoip/lookup", get(lookup))
        .route("/v1/nodes/geoip", get(nodes_geoip))
}

pub fn public_routes() -> Router<AppState> {
    Router::new()
}

/// 只露出首尾各 4 位。Go 原样返回明文 key，这里不再返回。
pub fn mask(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    if chars.len() <= 8 {
        return "*".repeat(8);
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}{}{tail}", "*".repeat(chars.len() - 8))
}

async fn get_key(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let key = settings::get_or_empty(&state.db, KEY).await?;
    Ok(Json(json!({ "has_key": !key.is_empty(), "key": mask(&key), "db_ready": state.geoip.ready() })))
}

#[derive(Deserialize)]
struct KeyBody {
    #[serde(default)]
    key: String,
}

async fn put_key(State(state): State<AppState>, JsonBody(b): JsonBody<KeyBody>) -> ApiResult<Json<Value>> {
    let key = b.key.trim();
    let current = settings::get_or_empty(&state.db, KEY).await?;
    // 前端把 GET 拿到的打码值原样提交时，表示没改
    let unchanged = !current.is_empty() && key == mask(&current);
    if !unchanged {
        settings::set(&state.db, KEY, key).await?;
    }
    Ok(Json(json!({ "ok": true })))
}

async fn download(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let key = settings::get_or_empty(&state.db, KEY).await?;
    if key.is_empty() {
        return Err(ApiError::bad("未配置 MaxMind License Key"));
    }
    // 后台下载，前端轮询 db_ready
    tokio::spawn(async move {
        if let Err(e) = state.geoip.update(&state.db, &key).await {
            tracing::warn!("GeoIP 库下载失败: {e}");
        }
    });
    Ok(Json(json!({ "ok": true, "message": "开始下载数据库，请稍候…" })))
}

#[derive(Deserialize)]
struct LookupQuery {
    #[serde(default)]
    host: String,
}

fn not_ready() -> ApiError {
    ApiError::Unavailable(NOT_READY.into())
}

async fn lookup(State(state): State<AppState>, Query(q): Query<LookupQuery>) -> ApiResult<Response> {
    if !state.geoip.ready() {
        return Err(not_ready());
    }
    let host = q.host.trim();
    if host.is_empty() {
        return Err(ApiError::bad("host 参数不能为空"));
    }
    Ok(match state.geoip.lookup_host(host).await {
        Ok(info) => Json(info).into_response(),
        Err(e) => (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({ "error": e }))).into_response(),
    })
}

#[derive(Serialize)]
struct NodeGeo {
    node_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    info: Option<Info>,
    #[serde(skip_serializing_if = "String::is_empty")]
    error: String,
}

async fn nodes_geoip(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    if !state.geoip.ready() {
        return Err(not_ready());
    }
    let nodes = Node::list(&state.db).await?;
    // 主机名要做 DNS 解析，并发查
    let mut tasks = tokio::task::JoinSet::new();
    for (i, node) in nodes.iter().enumerate() {
        let (state, host) = (state.clone(), node.public_host());
        tasks.spawn(async move {
            let res = match host {
                Some(h) => state.geoip.lookup_host(&h).await,
                None => Err("无法解析地址".to_string()),
            };
            (i, res)
        });
    }
    let mut results: Vec<NodeGeo> = nodes.iter().map(|n| NodeGeo { node_id: n.id.clone(), info: None, error: String::new() }).collect();
    while let Some(done) = tasks.join_next().await {
        let (i, res) = done.map_err(ApiError::internal)?;
        match res {
            Ok(info) => results[i].info = Some(info),
            Err(e) => results[i].error = e,
        }
    }
    Ok(Json(json!({ "results": results })))
}
