//! 用户自助页 `/user/<订阅令牌>` 的接口。不用登录，路径里的订阅令牌就是凭据；
//! 账号密码登录（`/v1/user/login`）只是换回订阅令牌，不建会话。

use std::collections::HashSet;

use axum::extract::multipart::MultipartRejection;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{ApiError, ApiResult};
use crate::http::JsonBody;
use crate::http::tickets::{self, Image, Message, Ticket};
use crate::model::User;
use crate::state::AppState;

/// 管理后台接口（要管理员登录）。
pub fn routes() -> Router<AppState> {
    Router::new()
}

/// 公开接口（不要管理员登录）。
pub fn public_routes() -> Router<AppState> {
    Router::new()
        .route("/v1/user/login", post(login))
        .route("/v1/portal/{token}", get(info))
        .route("/v1/portal/{token}/info", get(info))
        .route("/v1/portal/{token}/daily-usage", get(daily_usage))
        .route("/v1/portal/{token}/node-usage", get(node_usage))
        .route("/v1/portal/{token}/hosts", get(hosts))
        .route("/v1/portal/{token}/hosts/exclude", post(exclude_host))
        .route("/v1/portal/{token}/reset-token", post(reset_token))
        .route("/v1/portal/{token}/reset-traffic", post(reset_traffic))
        .route("/v1/portal/{token}/auto-traffic-reset", post(auto_traffic_reset))
        .route("/v1/portal/{token}/tickets", get(list_tickets).post(create_ticket))
        .route("/v1/portal/{token}/tickets/{id}", get(ticket_detail))
        .route("/v1/portal/{token}/tickets/{id}/reply", post(reply_ticket))
        .route("/v1/portal/{token}/tickets/{id}/images", tickets::upload_route(post(upload_image)))
}

/// 按订阅令牌找用户。比较交给数据库（唯一索引查找），与 Go 一样只区分「空」和「无效」。
async fn portal_user(state: &AppState, token: &str) -> ApiResult<User> {
    if token.is_empty() {
        return Err(ApiError::bad("sub_token is required"));
    }
    User::by_sub_token(&state.db, token).await?.ok_or_else(|| ApiError::not_found("invalid token"))
}

/// 订阅地址：按请求的来源拼（经反向代理时看 X-Forwarded-*），与 Go 相同。
fn sub_url(headers: &HeaderMap, token: &str) -> String {
    let h = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).filter(|v| !v.is_empty());
    let scheme = if h("x-forwarded-proto") == Some("https") { "https" } else { "http" };
    let host = h("x-forwarded-host").or_else(|| h("host")).unwrap_or_default();
    format!("{scheme}://{host}/sub/{token}")
}

// ── 账号密码登录 ────────────────────────────────────────────────

/// 自助页登录按账号计失败次数（小写、去空格），每个账号在锁定期内最多被试 10 次。
/// 被锁的用户仍可凭订阅链接进入自助页。
fn limiter_key(username: &str) -> String {
    username.trim().to_lowercase()
}

#[derive(Deserialize)]
struct LoginBody {
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
}

async fn login(State(state): State<AppState>, JsonBody(b): JsonBody<LoginBody>) -> ApiResult<Response> {
    let username = b.username.trim();
    if username.is_empty() || b.password.is_empty() {
        return Err(ApiError::bad("username and password are required"));
    }
    if b.password.len() > 72 {
        return Err(ApiError::bad("password too long"));
    }
    if state.portal_login_limiter.locked(&limiter_key(username)) {
        return Err(ApiError::TooManyRequests("too many failed attempts, try again later".into()));
    }
    // 管理员不能从这里登录：管理员只走 /v1/auth/login（按 IP 锁定），否则这里就成了爆破管理员密码的入口。
    let row: Option<(String, String)> = sqlx::query_as("SELECT password, COALESCE(sub_token, '') FROM users WHERE username = $1 AND is_admin = FALSE")
        .bind(username)
        .fetch_optional(&state.db)
        .await?;
    let invalid = || ApiError::UnauthorizedMsg("invalid credentials".into());
    let (hash, sub_token) = row.ok_or_else(invalid)?;
    if hash.is_empty() {
        return Err(ApiError::UnauthorizedMsg("password not set, please contact admin".into()));
    }
    let password = b.password;
    let ok = tokio::task::spawn_blocking(move || bcrypt::verify(password, &hash).unwrap_or(false)).await.unwrap_or(false);
    if !ok {
        state.portal_login_limiter.fail(limiter_key(username));
        return Err(invalid());
    }
    state.portal_login_limiter.clear(&limiter_key(username));
    if sub_token.is_empty() {
        return Ok((StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "user has no sub_token" }))).into_response());
    }
    Ok(Json(json!({ "sub_token": sub_token })).into_response())
}

// ── 重置订阅令牌 ────────────────────────────────────────────────

/// 换新的订阅令牌和代理密码（AnyTLS 和 SS 的用户密钥都由它派生）：旧链接泄露后用户自己作废它。
async fn reset_token(State(state): State<AppState>, Path(token): Path<String>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let user = portal_user(&state, &token).await?;

    let token = crate::http::auth::random_hex(16);
    sqlx::query("UPDATE users SET sub_token = $2, secret = $3 WHERE id = $1")
        .bind(&user.id)
        .bind(&token)
        .bind(crate::http::auth::random_hex(16))
        .execute(&state.db)
        .await?;
    state.nodes_changed();
    Ok(Json(json!({ "token": token, "sub_url": sub_url(&headers, &token) })))
}

// ── 账户信息和用量 ──────────────────────────────────────────────

async fn info(State(state): State<AppState>, Path(token): Path<String>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let user = portal_user(&state, &token).await?;
    let fmt = |t: Option<chrono::DateTime<Utc>>| t.map(crate::time::format);
    let mut v = json!({
        "username": user.username,
        "status": user.effective_status(),
        "sub_url": sub_url(&headers, &user.sub_token),
        "upload_bytes": user.upload_bytes,
        "download_bytes": user.download_bytes,
        "total_bytes": user.upload_bytes + user.download_bytes,
        "data_limit": user.traffic_limit,
        "expire_at": fmt(user.expire_at),
        "next_traffic_reset_at": fmt(crate::domain::users::next_traffic_reset_at(&user)),
        "auto_traffic_reset": user.auto_traffic_reset,
    });
    let anns = crate::http::announcements::for_portal(&state.db).await?;
    if !anns.is_empty() {
        v["announcements"] = json!(anns);
    }
    if !user.current_plan_id.is_empty() {
        let name: Option<String> =
            sqlx::query_scalar("SELECT COALESCE(name, '') FROM plans WHERE id = $1").bind(&user.current_plan_id).fetch_optional(&state.db).await?;
        if let Some(name) = name {
            v["plan_name"] = json!(name);
        }
    }
    Ok(Json(v))
}

#[derive(Serialize, sqlx::FromRow)]
struct DailyUsage {
    date: String,
    upload_bytes: i64,
    download_bytes: i64,
    raw_upload_bytes: i64,
    raw_download_bytes: i64,
}

/// 最近 7 天（UTC，含今天）每天的用量。
async fn daily_usage(State(state): State<AppState>, Path(token): Path<String>) -> ApiResult<Json<Value>> {
    let user = portal_user(&state, &token).await?;
    let since = crate::time::day(Utc::now() - chrono::Duration::days(6));
    let daily: Vec<DailyUsage> = sqlx::query_as(
        "SELECT date, COALESCE(SUM(billed_up), 0)::int8 AS upload_bytes, COALESCE(SUM(billed_down), 0)::int8 AS download_bytes,
            COALESCE(SUM(up_bytes), 0)::int8 AS raw_upload_bytes, COALESCE(SUM(down_bytes), 0)::int8 AS raw_download_bytes
         FROM usage_daily WHERE user_id = $1 AND date >= $2 GROUP BY date ORDER BY date",
    )
    .bind(&user.id)
    .bind(since)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(json!({ "daily": daily })))
}

#[derive(Serialize, sqlx::FromRow)]
struct NodeUsage {
    node_id: String,
    node_name: String,
    /// 计费流量（计入额度）。
    total_bytes: i64,
    /// 网卡实测的上传加下载。
    measured_bytes: i64,
}

/// 网卡实测计费从这天（UTC）起整天生效；之前的账本只有计费流量，各时期算法不同，没有可靠的实测数据。
const MEASURED_SINCE: &str = "2026-12-19";

#[derive(Deserialize)]
struct NodeUsageQuery {
    /// 只看这一天（UTC，`2026-12-19`）；不带就是整个周期。
    date: Option<String>,
}

/// 本周期（上次重置以来）或其中某一天各服务器的计费流量和实测流量，用量多的在前。12 月 19 日之前的旧数据没有实测，不显示；
/// 已删除的服务器合成一行"已删除的服务器"（不给用户看节点 id）。
async fn node_usage(State(state): State<AppState>, Path(token): Path<String>, Query(q): Query<NodeUsageQuery>) -> ApiResult<Json<Value>> {
    let user = portal_user(&state, &token).await?;
    let usage: Vec<NodeUsage> = sqlx::query_as(
        "SELECT x.node_id, x.node_name, SUM(x.billed)::int8 AS total_bytes, SUM(x.measured)::int8 AS measured_bytes
         FROM (SELECT COALESCE(n.id, '') AS node_id,
                  CASE WHEN n.id IS NOT NULL THEN COALESCE(NULLIF(n.name, ''), n.id) ELSE '已删除的服务器' END AS node_name,
                  d.billed_up + d.billed_down AS billed, d.up_bytes + d.down_bytes AS measured
               FROM usage_daily d LEFT JOIN nodes n ON n.id = d.node_id
               WHERE d.user_id = $1 AND d.date >= $2 AND ($3::text IS NULL OR d.date = $3)) x
         GROUP BY x.node_id, x.node_name
         HAVING SUM(x.billed) <> 0 OR SUM(x.measured) <> 0
         ORDER BY SUM(x.billed) DESC, x.node_name",
    )
    .bind(&user.id)
    .bind(MEASURED_SINCE)
    .bind(q.date)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(json!({ "usage": usage })))
}

// ── 线路选择 ────────────────────────────────────────────────────

#[derive(Serialize, sqlx::FromRow)]
struct PortalHost {
    host_id: String,
    protocol: String,
    country: String,
    region: String,
    network: String,
    entry: String,
    remark: String,
    node_name: String,
    /// 这条线路的计费倍率：实测流量 × 倍率计入已用流量。
    traffic_rate: f64,
    excluded: bool,
}

/// 用户能用的全部线路（跳过已停用节点）及是否被用户自己排除。
async fn hosts(State(state): State<AppState>, Path(token): Path<String>) -> ApiResult<Json<Value>> {
    let user = portal_user(&state, &token).await?;
    let rows: Vec<PortalHost> = sqlx::query_as(
        "SELECT h.id AS host_id, COALESCE(ib.protocol, '') AS protocol, COALESCE(h.country, '') AS country, COALESCE(h.region, '') AS region,
            COALESCE(h.network, '') AS network, COALESCE(h.entry, '') AS entry, COALESCE(h.remark, '') AS remark,
            COALESCE(n.name, '') AS node_name, COALESCE(ib.traffic_rate, 1)::float8 AS traffic_rate,
            EXISTS (SELECT 1 FROM user_host_exclusions x WHERE x.user_id = $1 AND x.host_id = h.id) AS excluded
         FROM user_inbounds ui
         JOIN inbounds ib ON ib.id = ui.inbound_id
         JOIN hosts h ON h.inbound_id = ib.id
         JOIN nodes n ON n.id = ib.node_id
         WHERE ui.user_id = $1 AND NOT n.disabled
         ORDER BY ui.id, h.id",
    )
    .bind(&user.id)
    .fetch_all(&state.db)
    .await?;
    let mut seen = HashSet::new();
    let hosts: Vec<PortalHost> = rows.into_iter().filter(|h| seen.insert(h.host_id.clone())).collect();
    Ok(Json(json!({ "hosts": hosts })))
}

#[derive(Deserialize)]
struct ExcludeBody {
    #[serde(default)]
    host_id: String,
    #[serde(default)]
    excluded: bool,
}

/// 排除或恢复一条线路。只影响该用户的订阅内容，节点配置不变，不用通知节点。
async fn exclude_host(State(state): State<AppState>, Path(token): Path<String>, body: axum::body::Bytes) -> ApiResult<Json<Value>> {
    let user = portal_user(&state, &token).await?;
    let b: ExcludeBody = tickets::parse(&body)?;
    if b.host_id.is_empty() {
        return Err(ApiError::bad("host_id is required"));
    }
    if b.excluded {
        // 只接受存在的线路（Go 什么 id 都收，表里会堆垃圾）。
        if !host_exists(&state, &b.host_id).await? {
            return Err(ApiError::not_found("host not found"));
        }
        sqlx::query("INSERT INTO user_host_exclusions (user_id, host_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
            .bind(&user.id)
            .bind(&b.host_id)
            .execute(&state.db)
            .await?;
    } else {
        sqlx::query("DELETE FROM user_host_exclusions WHERE user_id = $1 AND host_id = $2").bind(&user.id).bind(&b.host_id).execute(&state.db).await?;
    }
    Ok(Json(json!({ "ok": true })))
}

async fn host_exists(state: &AppState, id: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM hosts WHERE id = $1)").bind(id).fetch_one(&state.db).await
}

// ── 流量重置 ────────────────────────────────────────────────────

/// 不能自助重置的原因，给用户看的提示。
fn reset_refusal(reason: &str) -> &'static str {
    match reason {
        "traffic reset not allowed: status not active" => "当前账户状态无法自助重置流量",
        "traffic reset not allowed: no traffic used" => "当前没有可重置的流量",
        "traffic reset not allowed: permanent account" => "永久有效账户无法自助重置流量",
        "traffic reset not allowed: remaining validity too short" => "剩余有效期不足 30 天，无法自助重置流量",
        _ => "当前无法重置流量",
    }
}

/// 用 30 天有效期换一次流量清零。
async fn reset_traffic(State(state): State<AppState>, Path(token): Path<String>) -> ApiResult<Json<Value>> {
    let user = portal_user(&state, &token).await?;
    let now = Utc::now();
    user.check_traffic_reset(now).map_err(|r| ApiError::bad(reset_refusal(r)))?;
    // 条件在 UPDATE 里再判断一次；不成立说明刚才这段时间里账户变了。
    if !crate::domain::users::reset_for_validity(&state.db, &user.id, now).await? {
        return Err(ApiError::Conflict("账户状态已变化，请刷新后重试".into()));
    }
    state.nodes_changed();
    Ok(Json(json!({ "ok": true })))
}

/// 「流量用尽自动重置」开关。打开时若已超流量且满足条件，立即重置一次，不必等下一轮用量入账。
async fn auto_traffic_reset(State(state): State<AppState>, Path(token): Path<String>, body: axum::body::Bytes) -> ApiResult<Json<Value>> {
    let user = portal_user(&state, &token).await?;
    #[derive(Deserialize)]
    struct Body {
        enabled: Option<bool>,
    }
    let enabled = serde_json::from_slice::<Body>(&body).ok().and_then(|b| b.enabled).ok_or_else(|| ApiError::bad("enabled is required"))?;
    sqlx::query("UPDATE users SET auto_traffic_reset = $2 WHERE id = $1").bind(&user.id).bind(enabled).execute(&state.db).await?;
    let reset = enabled && crate::domain::users::auto_reset_if_limited(&state.db, &user.id, Utc::now()).await?;
    if reset {
        state.nodes_changed();
    }
    Ok(Json(json!({ "ok": true, "auto_traffic_reset": enabled, "reset": reset })))
}

// ── 工单 ────────────────────────────────────────────────────────

async fn list_tickets(State(state): State<AppState>, Path(token): Path<String>) -> ApiResult<Json<Value>> {
    let user = portal_user(&state, &token).await?;
    Ok(Json(json!({ "tickets": tickets::list_tickets(&state.db, Some(&user.id)).await? })))
}

/// 用户自己的工单；别人的工单与不存在一样回 404。
async fn own_ticket(state: &AppState, token: &str, id: &str) -> ApiResult<(User, Ticket)> {
    let user = portal_user(state, token).await?;
    match tickets::get_ticket(&state.db, id).await? {
        Some(t) if t.user_id == user.id => Ok((user, t)),
        _ => Err(ApiError::not_found("ticket not found")),
    }
}

async fn ticket_detail(State(state): State<AppState>, Path((token, id)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    let (_, t) = own_ticket(&state, &token, &id).await?;
    Ok(Json(tickets::detail_json(&state.db, t).await?))
}

#[derive(Deserialize)]
struct CreateBody {
    #[serde(default)]
    title: String,
    #[serde(default)]
    content: String,
}

async fn create_ticket(State(state): State<AppState>, Path(token): Path<String>, body: axum::body::Bytes) -> ApiResult<Json<Ticket>> {
    let user = portal_user(&state, &token).await?;
    let b: CreateBody = tickets::parse(&body)?;
    if b.title.trim().is_empty() || b.content.trim().is_empty() {
        return Err(ApiError::bad("title and content are required"));
    }
    Ok(Json(tickets::create_ticket(&state.db, &user, &b.title, &b.content).await?))
}

async fn reply_ticket(State(state): State<AppState>, Path((token, id)): Path<(String, String)>, body: axum::body::Bytes) -> ApiResult<Json<Message>> {
    let (_, t) = own_ticket(&state, &token, &id).await?;
    if t.status == tickets::STATUS_CLOSED {
        return Err(ApiError::bad("ticket is closed"));
    }
    let b: tickets::ReplyBody = tickets::parse(&body)?;
    tickets::check_reply(&b)?;
    Ok(Json(tickets::add_reply(&state.db, &t.id, &b.content, false).await?))
}

async fn upload_image(
    State(state): State<AppState>,
    Path((token, id)): Path<(String, String)>,
    mp: Result<Multipart, MultipartRejection>,
) -> ApiResult<Json<Image>> {
    let (_, t) = own_ticket(&state, &token, &id).await?;
    Ok(Json(tickets::save_image(&state, &t.id, mp).await?))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn limiter_locks_per_account_case_insensitive() {
        let l = crate::http::auth::LoginLimiter::<String>::default();
        let t0 = Instant::now();
        for _ in 0..9 {
            l.fail_at(limiter_key("Alice"), t0);
        }
        assert!(!l.locked_at(&limiter_key("alice"), t0));
        l.fail_at(limiter_key(" alice "), t0);
        assert!(l.locked_at(&limiter_key("ALICE"), t0));
        assert!(!l.locked_at(&limiter_key("bob"), t0));
        // 锁定期过后自动解锁
        assert!(!l.locked_at(&limiter_key("alice"), t0 + crate::http::auth::LOCK + Duration::from_secs(1)));
        l.fail_at(limiter_key("carol"), t0);
        l.clear(&limiter_key("Carol"));
        assert!(l.is_empty());
    }

    #[test]
    fn sub_url_follows_proxy_headers() {
        let mut h = HeaderMap::new();
        h.insert("host", "127.0.0.1:8080".parse().unwrap());
        assert_eq!(sub_url(&h, "abc"), "http://127.0.0.1:8080/sub/abc");
        h.insert("x-forwarded-proto", "https".parse().unwrap());
        h.insert("x-forwarded-host", "a.example.com".parse().unwrap());
        assert_eq!(sub_url(&h, "abc"), "https://a.example.com/sub/abc");
    }

    #[test]
    fn refusal_messages() {
        let u = User { status: "disabled".into(), ..Default::default() };
        assert_eq!(reset_refusal(u.check_traffic_reset(Utc::now()).unwrap_err()), "当前账户状态无法自助重置流量");
        let u = User { status: "active".into(), upload_bytes: 1, ..Default::default() };
        assert_eq!(reset_refusal(u.check_traffic_reset(Utc::now()).unwrap_err()), "永久有效账户无法自助重置流量");
    }
}
