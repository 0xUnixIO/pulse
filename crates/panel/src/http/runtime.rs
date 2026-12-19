//! 节点注册，以及经节点长连接完成的管理操作：在线状态、当前配置、实时日志、重新下发、升级、实时速率。

use std::collections::HashMap;
use std::convert::Infallible;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use pulse_api::wire::{Answer, Call, StreamItem, UpdateRequest};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::error::{ApiError, ApiResult};
use crate::hub::CallError;
use crate::nodecfg;
use crate::state::AppState;

/// 发布节点程序的仓库。资产命名：`pulse-node-<架构>-<系统>`（如 `pulse-node-x86_64-linux`）及同名 `.sha256`。
const RELEASE_REPO: &str = "0xUnixIO/pulse";
/// 节点下载、校验、试运行新版本的时限。
const UPDATE_TIMEOUT: Duration = Duration::from_secs(660);
const STATUS_TIMEOUT: Duration = Duration::from_secs(10);
/// 实时速率的刷新间隔。
const METRICS_INTERVAL: Duration = Duration::from_secs(3);
/// 长连接网页没内容时也每隔这么久发个注释，免得被中间的代理当成空闲断掉。
const SSE_KEEPALIVE: Duration = Duration::from_secs(15);

pub fn public_routes() -> Router<AppState> {
    Router::new().route("/v1/node-enroll", post(enroll))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/nodes/{id}/runtime", get(runtime_info))
        .route("/v1/nodes/{id}/runtime/status", get(runtime_status))
        .route("/v1/nodes/{id}/runtime/config", get(runtime_config))
        .route("/v1/nodes/{id}/runtime/logs/stream", get(logs_stream))
        .route("/v1/nodes/{id}/runtime/restart", post(reapply))
        .route("/v1/nodes/{id}/update", post(update))
        .route("/v1/nodes/metrics/stream", get(metrics_stream))
        .route("/v1/system/nodes/apply", post(apply_all))
        .route("/v1/system/update/check", get(update_check))
}

impl From<CallError> for ApiError {
    fn from(e: CallError) -> Self {
        match e {
            CallError::Offline => ApiError::Unavailable("节点不在线".into()),
            CallError::Timeout | CallError::Closed => ApiError::Unavailable(e.to_string()),
            CallError::Node(m) => ApiError::Unavailable(format!("节点: {m}")),
        }
    }
}

// ── 注册 ──────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct EnrollRequest {
    #[serde(default)]
    node_id: String,
    #[serde(default)]
    csr_pem: String,
    #[serde(default)]
    enroll_token: String,
}

fn enroll_error(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

/// 节点用一次性令牌换身份证书。私钥在节点上生成，这里只签它的证书请求。
async fn enroll(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    enroll_inner(&state, &headers, &body).await
}

async fn enroll_inner(state: &AppState, headers: &HeaderMap, body: &[u8]) -> Response {
    let Ok(req) = serde_json::from_slice::<EnrollRequest>(body) else {
        return enroll_error(StatusCode::BAD_REQUEST, "invalid json body");
    };
    let (node_id, csr, token) = (req.node_id.trim(), req.csr_pem.trim(), req.enroll_token.trim());
    if node_id.is_empty() || csr.is_empty() || token.is_empty() {
        return enroll_error(StatusCode::BAD_REQUEST, "node_id, csr_pem and enroll_token are required");
    }
    let Some(ca) = state.hub.ca() else {
        tracing::error!("节点注册失败：面板没有节点 CA");
        return enroll_error(StatusCode::INTERNAL_SERVER_ERROR, "internal error");
    };
    // 先签（不合法的请求不消耗令牌），再原子地核销令牌
    let cert = match ca.sign_node_csr(csr, node_id) {
        Ok(c) => c,
        Err(e) => {
            tracing::info!(node = %node_id, "节点注册：证书请求无效: {e}");
            return enroll_error(StatusCode::BAD_REQUEST, "invalid csr");
        }
    };
    let consumed = sqlx::query_scalar::<_, String>(
        "UPDATE enroll_tokens SET consumed_at = now() WHERE token = $1 AND node_id = $2 AND consumed_at IS NULL AND expires_at > now() RETURNING node_id",
    )
    .bind(token)
    .bind(node_id)
    .fetch_optional(&state.db)
    .await;
    match consumed {
        Ok(Some(_)) => {}
        Ok(None) => {
            tracing::info!(node = %node_id, "节点注册：令牌无效或已过期");
            return enroll_error(StatusCode::UNAUTHORIZED, "invalid or expired token");
        }
        Err(e) => {
            tracing::error!("节点注册：核销令牌失败: {e}");
            return enroll_error(StatusCode::INTERNAL_SERVER_ERROR, "internal error");
        }
    }
    let link_url = if state.config.node_link_url.is_empty() {
        let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or_default();
        format!("https://{host}")
    } else {
        state.config.node_link_url.clone()
    };
    tracing::info!(node = %node_id, "节点注册成功");
    Json(json!({ "cert_pem": cert, "ca_cert_pem": ca.cert_pem(), "link_url": link_url })).into_response()
}

// ── 状态与配置 ────────────────────────────────────────────────────

async fn runtime_info(State(state): State<AppState>, Path(id): Path<String>) -> Json<Value> {
    let Some(s) = state.hub.session(&id) else {
        return Json(json!({ "available": false, "last_error": "节点不在线" }));
    };
    let apply = s.apply.lock().clone();
    Json(json!({
        "available": true,
        "node_version": s.hello.version,
        "hostname": s.hello.hostname,
        "target": s.hello.target,
        "peer": s.peer.ip().to_canonical().to_string(),
        "connected_at": crate::time::format(s.connected_at),
        "revision": s.revision(),
        "applied_at": apply.applied_at.map(crate::time::format),
        "last_error": apply.last_error,
        "warnings": apply.warnings,
    }))
}

async fn runtime_status(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    match state.hub.call(&id, Call::Status, STATUS_TIMEOUT).await? {
        Answer::Status(s) => Ok(Json(serde_json::to_value(*s).map_err(ApiError::internal)?)),
        other => Err(ApiError::Unavailable(format!("节点答非所问: {other:?}"))),
    }
}

/// 面板此刻会给这个节点下发的配置（证书私钥不显示）。
async fn runtime_config(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let snap = state.hub.snapshot(&state).await?;
    let built = nodecfg::build(&snap, &id, Utc::now()).ok_or_else(|| ApiError::not_found("node not found"))?;
    let mut cfg = built.config;
    if let Some(s) = state.hub.session(&id) {
        cfg.revision = s.revision();
    }
    for c in &mut cfg.certificates {
        c.key = "(已隐藏)".into();
    }
    let text = serde_json::to_string_pretty(&cfg).map_err(ApiError::internal)?;
    Ok(Json(json!({ "config": text, "warnings": built.warnings })))
}

async fn reapply(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !state.hub.force_apply(&id) {
        return Err(CallError::Offline.into());
    }
    Ok(Json(json!({ "ok": true })))
}

async fn apply_all(State(state): State<AppState>) -> Json<Value> {
    Json(json!({ "nodes": state.hub.force_apply_all() }))
}

// ── 实时内容（Server-Sent Events）──────────────────────────────────

fn sse(stream: impl futures_util::Stream<Item = Result<Bytes, Infallible>> + Send + 'static) -> Response {
    let mut r = Body::from_stream(stream).into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    // 让 nginx 之类的反代别攒着不发
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    r
}

fn sse_data(text: &str) -> Bytes {
    let mut s = String::with_capacity(text.len() + 8);
    for line in text.split('\n') {
        s.push_str("data: ");
        s.push_str(line.trim_end_matches('\r'));
        s.push('\n');
    }
    s.push('\n');
    Bytes::from(s)
}

/// 先发最近的日志，再持续推送新日志。网页关掉时让节点停止。
async fn logs_stream(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Response> {
    let call = state.hub.stream(&id, Call::Logs { lines: 300, follow: true }).await?;
    let stream = futures_util::stream::unfold(Some(call), |call| async move {
        let mut call = call?;
        tokio::select! {
            item = call.items.recv() => item.map(|StreamItem::Log { line }| (Ok(sse_data(&line)), Some(call))),
            done = &mut call.done => {
                let text = match done {
                    Ok(Err(e)) => format!("（节点: {e}）"),
                    Ok(Ok(_)) => "（日志结束）".into(),
                    Err(_) => "（与节点的连接断开了）".into(),
                };
                Some((Ok(sse_data(&text)), None))
            }
            _ = tokio::time::sleep(SSE_KEEPALIVE) => Some((Ok(Bytes::from_static(b": keepalive\n\n")), Some(call))),
        }
    });
    Ok(sse(stream))
}

/// 各在线节点的实时上下行速率和连接数。看的时候才去问节点。
async fn metrics_stream(State(state): State<AppState>) -> Response {
    struct Sampler {
        state: AppState,
        last: HashMap<String, (Instant, u64, u64)>,
        first: bool,
    }
    let s = Sampler { state, last: HashMap::new(), first: true };
    let stream = futures_util::stream::unfold(s, |mut s| async move {
        if !s.first {
            tokio::time::sleep(METRICS_INTERVAL).await;
        }
        s.first = false;
        let ids = s.state.hub.online_ids();
        let calls = ids.iter().map(|id| {
            let hub = &s.state.hub;
            async move { (id.clone(), hub.call(id, Call::Usage, Duration::from_secs(5)).await) }
        });
        let answers = futures_util::future::join_all(calls).await;
        let mut items = vec![];
        let mut seen = HashMap::new();
        for (id, answer) in answers {
            let Ok(Answer::Usage(r)) = answer else { continue };
            let u = &r.usage;
            let up = u.accounts.iter().map(|a| a.up).chain(u.listeners.iter().map(|l| l.up)).sum::<u64>();
            let down = u.accounts.iter().map(|a| a.down).chain(u.listeners.iter().map(|l| l.down)).sum::<u64>();
            let now = Instant::now();
            let (up_speed, down_speed) = match s.last.get(&id) {
                Some((t, pu, pd)) if up >= *pu && down >= *pd => {
                    let secs = now.duration_since(*t).as_secs_f64().max(0.001);
                    (((up - pu) as f64 / secs) as u64, ((down - pd) as f64 / secs) as u64)
                }
                _ => (0, 0),
            };
            seen.insert(id.clone(), (now, up, down));
            items.push(json!({
                "node_id": id,
                "running": true,
                "upload_speed": up_speed,
                "download_speed": down_speed,
                "connections": u.connections,
            }));
        }
        s.last = seen;
        let text = serde_json::to_string(&items).unwrap_or_else(|_| "[]".into());
        Some((Ok::<_, Infallible>(sse_data(&text)), s))
    });
    sse(stream)
}

// ── 升级 ─────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

static RELEASE_CACHE: Mutex<Option<(Instant, std::sync::Arc<Release>)>> = Mutex::const_new(None);

fn github() -> reqwest::Client {
    reqwest::Client::builder().timeout(Duration::from_secs(15)).user_agent(concat!("pulse-panel/", env!("CARGO_PKG_VERSION"))).build().unwrap_or_default()
}

/// GitHub 上最新的发布，缓存 10 分钟。
async fn latest_release() -> Result<std::sync::Arc<Release>, String> {
    let mut cache = RELEASE_CACHE.lock().await;
    if let Some((at, r)) = cache.as_ref()
        && at.elapsed() < Duration::from_secs(600)
    {
        return Ok(r.clone());
    }
    let resp = github()
        .get(format!("https://api.github.com/repos/{RELEASE_REPO}/releases/latest"))
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .await
        .map_err(|e| format!("请求 GitHub 失败: {}", e.without_url()))?;
    if !resp.status().is_success() {
        return Err(format!("GitHub 返回 {}", resp.status()));
    }
    let r: Release = resp.json().await.map_err(|e| format!("GitHub 响应无法解析: {}", e.without_url()))?;
    let r = std::sync::Arc::new(r);
    *cache = Some((Instant::now(), r.clone()));
    Ok(r)
}

fn version_of(tag: &str) -> &str {
    tag.strip_prefix('v').unwrap_or(tag)
}

/// `latest` 是否比 `current` 新（按 x.y.z 数字比较）。认不出的版本号一律当作不新，宁可不升级也不降级。
fn is_newer(latest: &str, current: &str) -> bool {
    fn parse(v: &str) -> Option<(u64, u64, u64)> {
        let v = v.split(['-', '+']).next()?;
        let mut it = v.split('.').map(|p| p.parse::<u64>().ok());
        let r = (it.next()??, it.next()??, it.next()??);
        it.next().is_none().then_some(r)
    }
    matches!((parse(latest), parse(current)), (Some(l), Some(c)) if l > c)
}

async fn update_check() -> ApiResult<Json<Value>> {
    let r = latest_release().await.map_err(ApiError::Unavailable)?;
    Ok(Json(json!({ "latest": version_of(&r.tag_name), "current": env!("CARGO_PKG_VERSION") })))
}

/// 让节点升级到最新发布：节点自己下载、校验、试运行，换好后退出由 systemd 拉起。
async fn update(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let session = state.hub.session(&id).ok_or(CallError::Offline)?;
    let release = latest_release().await.map_err(ApiError::Unavailable)?;
    let version = version_of(&release.tag_name).to_string();
    // 只往新版本升：GitHub 上的"最新发布"可能比节点正在跑的版本旧（例如旧的 Go 版），不能降级
    if !is_newer(&version, &session.hello.version) {
        return Ok(Json(json!({ "ok": true, "version": session.hello.version, "latest": version, "message": "已是最新版本" })));
    }
    let name = format!("pulse-node-{}", session.hello.target);
    let find = |n: &str| release.assets.iter().find(|a| a.name == n).map(|a| a.browser_download_url.clone());
    let url = find(&name).ok_or_else(|| ApiError::bad(format!("发布 {} 里没有 {name}", release.tag_name)))?;
    let sum_url = find(&format!("{name}.sha256")).ok_or_else(|| ApiError::bad(format!("发布 {} 里没有 {name}.sha256", release.tag_name)))?;
    let sum = github()
        .get(&sum_url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| ApiError::Unavailable(format!("下载校验值失败: {}", e.without_url())))?
        .text()
        .await
        .map_err(|e| ApiError::Unavailable(format!("下载校验值失败: {}", e.without_url())))?;
    let sha256 = sum.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ApiError::Unavailable(format!("{name}.sha256 内容不对")));
    }
    tracing::info!(node = %id, from = %session.hello.version, to = %version, "开始升级节点");
    state.hub.call(&id, Call::Update(UpdateRequest { version: version.clone(), url, sha256 }), UPDATE_TIMEOUT).await?;
    Ok(Json(json!({ "ok": true, "version": version })))
}

#[cfg(test)]
mod tests {
    use super::is_newer;

    #[test]
    fn only_upgrades() {
        assert!(is_newer("0.4.0", "0.1.0"));
        assert!(is_newer("1.0.0", "0.9.9"));
        assert!(is_newer("0.1.10", "0.1.9"));
        // 旧 Go 版 0.3.48 比 Rust 版 0.4.0 旧，不能"升级"过去
        assert!(!is_newer("0.3.48", "0.4.0"));
        assert!(!is_newer("0.4.0", "0.4.0"));
        assert!(!is_newer("garbage", "0.1.0"));
        assert!(!is_newer("0.4.0", "dev"));
        assert!(!is_newer("0.4", "0.1.0"));
        assert!(is_newer("0.4.1-rc1", "0.4.0"));
    }
}
