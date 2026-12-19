//! 管理后台的用户接口：列表、增删改、重置流量、全局凭据、订阅令牌、订阅访问记录、按节点用量。
//!
//! 改用户只写请求里给出的列（针对性 UPDATE），不整行写回，避免覆盖用量入账同时写入的计数。

use std::collections::HashSet;

use axum::extract::{Path, Query, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;

use crate::domain;
use crate::domain::users::{CreateError, NewUser};
use crate::error::{ApiError, ApiResult};
use crate::http::JsonBody;
use crate::http::auth::random_hex;
use crate::model::user::{RESET_NO, STATUS_ACTIVE, STATUS_DISABLED, STATUS_EXPIRED, STATUS_LIMITED};
use crate::model::{Inbound, User, UserInbound};
use crate::state::AppState;

/// bcrypt 只看前 72 字节，更长的密码直接拒绝。
const DEFAULT_SUB_LOGS: i64 = 50;
const MAX_SUB_LOGS: i64 = 200;

/// 管理后台接口（要管理员登录）。
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/users", get(list).post(create))
        .route("/v1/users/{id}", get(get_one).put(update).delete(remove))
        .route("/v1/users/{id}/inbounds", get(inbounds))
        .route("/v1/users/{id}/reset-traffic", post(reset_traffic))
        .route("/v1/users/{id}/regenerate-sub-token", post(regenerate_sub_token))
        .route("/v1/users/{id}/credentials", put(set_credentials))
        .route("/v1/users/{id}/sub-logs", get(sub_logs))
        .route("/v1/users/{id}/node-usage", get(node_usage))
}

/// 公开接口（不要管理员登录）。
pub fn public_routes() -> Router<AppState> {
    Router::new()
}

fn user_not_found() -> ApiError {
    ApiError::not_found("user not found")
}

fn valid_strategy(s: &str) -> bool {
    matches!(s, RESET_NO | "day" | "week" | "month" | "year")
}

async fn hash_password(password: String) -> ApiResult<String> {
    if password.len() > crate::http::auth::MAX_PASSWORD {
        return Err(ApiError::bad("password too long"));
    }
    crate::http::auth::bcrypt_hash(password).await
}

/// 请求里的时间（RFC3339 或日期），`null` 为 None。格式不对按 JSON 错误回 400，与 Go 解析 time.Time 失败一样。
fn de_time<'de, D: Deserializer<'de>>(d: D) -> Result<Option<DateTime<Utc>>, D::Error> {
    match Option::<String>::deserialize(d)? {
        None => Ok(None),
        Some(s) => crate::time::parse(&s).map(Some).ok_or_else(|| serde::de::Error::custom(format!("bad time: {s}"))),
    }
}

/// 可清空的时间：字段缺省为 None（不改），`null` 为 Some(None)（清空），有值为 Some(Some(t))。
fn de_nullable_time<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Option<DateTime<Utc>>>, D::Error> {
    de_time(d).map(Some)
}

// ── 列表和详情 ───────────────────────────────────────────────

#[derive(Deserialize)]
struct ListQuery {
    #[serde(default)]
    search: String,
    #[serde(default)]
    status: String,
}

#[derive(Serialize)]
struct ListItem<'a> {
    #[serde(flatten)]
    user: &'a User,
    effective_status: &'static str,
}

async fn list(State(state): State<AppState>, Query(q): Query<ListQuery>) -> ApiResult<Json<Value>> {
    let search = q.search.trim().to_lowercase();
    let status = q.status.trim().to_lowercase();
    let now = Utc::now();
    // 管理员也存在 users 表里，但不是订阅用户
    let users = User::select(&state.db, "is_admin = FALSE ORDER BY id", &[]).await?;
    let items: Vec<ListItem> = users
        .iter()
        .map(|user| ListItem { user, effective_status: user.effective_status_at(now) })
        .filter(|i| status.is_empty() || i.effective_status == status)
        .filter(|i| search.is_empty() || i.user.username.to_lowercase().contains(&search))
        .collect();
    Ok(Json(json!({ "total": items.len(), "users": items })))
}

async fn get_one(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let user = User::get(&state.db, &id).await?.ok_or_else(user_not_found)?;
    Ok(Json(with_status(&user)))
}

/// 单个用户的返回：用户本身加上算出来的实际状态（到期、超额等）。
fn with_status(user: &User) -> Value {
    json!(ListItem { user, effective_status: user.effective_status_at(Utc::now()) })
}

async fn inbounds(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let list = UserInbound::select(&state.db, "user_id = $1 ORDER BY id", &[&id]).await?;
    Ok(Json(json!({ "total": list.len(), "inbounds": list })))
}

// ── 新建 ─────────────────────────────────────────────────────

#[derive(Deserialize)]
struct CreateRequest {
    #[serde(default)]
    username: String,
    #[serde(default, rename = "traffic_limit_bytes")]
    traffic_limit: i64,
    #[serde(default, deserialize_with = "de_time")]
    expire_at: Option<DateTime<Utc>>,
    #[serde(default)]
    data_limit_reset_strategy: String,
    #[serde(default)]
    note: String,
    /// 单独授权的线路（不含来自用户组的）。
    #[serde(default)]
    inbound_ids: Vec<String>,
    /// 加入的用户组，组里的线路自动授权。
    #[serde(default)]
    group_ids: Vec<String>,
    /// 用户自助页的登录密码，空则不设。
    #[serde(default)]
    password: String,
}

async fn create(State(state): State<AppState>, JsonBody(req): JsonBody<CreateRequest>) -> ApiResult<Json<Value>> {
    let username = req.username.trim().to_string();
    if username.is_empty() {
        return Err(ApiError::bad("username is required"));
    }
    if !req.data_limit_reset_strategy.is_empty() && !valid_strategy(&req.data_limit_reset_strategy) {
        return Err(ApiError::bad("invalid data_limit_reset_strategy"));
    }
    if req.traffic_limit < 0 {
        return Err(ApiError::bad("invalid traffic_limit_bytes"));
    }
    // 先算好哈希，不在事务里等 bcrypt
    let hash = if req.password.is_empty() { None } else { Some(hash_password(req.password).await?) };

    let mut tx = state.db.begin().await?;
    let new = NewUser {
        username,
        note: req.note.trim().to_string(),
        expire_at: req.expire_at,
        data_limit_reset_strategy: req.data_limit_reset_strategy,
        traffic_limit: req.traffic_limit,
        plan_traffic_limit: req.traffic_limit,
        ..Default::default()
    };
    let user = domain::users::create(&mut *tx, new).await.map_err(|e| match e {
        CreateError::UsernameTaken => ApiError::Conflict("username already exists".into()),
        CreateError::Db(e) => e.into(),
    })?;
    if let Some(hash) = hash {
        sqlx::query("UPDATE users SET password = $2 WHERE id = $1").bind(&user.id).bind(hash).execute(&mut *tx).await?;
    }
    let direct = sync_direct_grants(&mut tx, &user.id, &req.inbound_ids).await?;
    let grouped = !domain::groups::add_member(&mut tx, &user.id, &req.group_ids).await?.is_empty();
    let user = User::get(&mut *tx, &user.id).await?.ok_or_else(user_not_found)?;
    tx.commit().await?;
    if direct || grouped {
        state.nodes_changed();
    }
    Ok(Json(with_status(&user)))
}

// ── 修改 ─────────────────────────────────────────────────────

#[derive(Deserialize)]
struct UpdateRequest {
    /// 空为不改。只能是 active / disabled（on_hold 已取消）。
    #[serde(default)]
    status: String,
    /// 缺省不改，`null` 改为永久。
    #[serde(default, deserialize_with = "de_nullable_time")]
    expire_at: Option<Option<DateTime<Utc>>>,
    #[serde(default)]
    data_limit_reset_strategy: String,
    /// 负数视为不改（与 Go 相同）。改了限额时套餐基础额度跟着改，除非同时给了下面的字段。
    #[serde(default, rename = "traffic_limit_bytes")]
    traffic_limit: Option<i64>,
    #[serde(default, rename = "plan_traffic_limit_bytes")]
    plan_traffic_limit: Option<i64>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default, deserialize_with = "de_time")]
    last_traffic_reset_at: Option<DateTime<Utc>>,
    #[serde(default, rename = "clear_last_traffic_reset_at")]
    clear_last_traffic_reset: bool,
    /// 单独授权的线路（不含来自用户组的），缺省不改。来自用户组的授权由 group_ids 管。
    #[serde(default)]
    inbound_ids: Option<Vec<String>>,
    /// 所在的全部用户组，缺省不改：不在列表里的组会退出，组里的线路授权随之收回。
    #[serde(default)]
    group_ids: Option<Vec<String>>,
    /// 自助页密码：空串清除，非空设为新密码。
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    auto_traffic_reset: Option<bool>,
}

async fn update(State(state): State<AppState>, Path(id): Path<String>, JsonBody(mut req): JsonBody<UpdateRequest>) -> ApiResult<Json<Value>> {
    match req.status.as_str() {
        "" | STATUS_ACTIVE | STATUS_DISABLED => {}
        // 超流量、到期是算出来的状态，库里不存：编辑框原样回传时不改状态
        STATUS_LIMITED | STATUS_EXPIRED => req.status.clear(),
        _ => return Err(ApiError::bad("invalid status")),
    }
    if !req.data_limit_reset_strategy.is_empty() && !valid_strategy(&req.data_limit_reset_strategy) {
        return Err(ApiError::bad("invalid data_limit_reset_strategy"));
    }
    if User::get(&state.db, &id).await?.is_none() {
        return Err(user_not_found());
    }
    // 先校验、算好哈希，之后所有修改在一个事务里，不会改一半
    let password = match req.password {
        None => None,
        Some(p) if p.is_empty() => Some(String::new()),
        Some(p) => Some(hash_password(p).await?),
    };
    let traffic_limit = req.traffic_limit.filter(|n| *n >= 0);
    let last_reset = if req.clear_last_traffic_reset { None } else { req.last_traffic_reset_at };
    let fmt = |t: Option<DateTime<Utc>>| t.map(crate::time::format);

    let mut tx = state.db.begin().await?;
    sqlx::query(
        "UPDATE users SET
            status = COALESCE($2, status),
            expire_at = CASE WHEN $3 THEN $4 ELSE expire_at END,
            data_limit_reset_strategy = COALESCE($5, data_limit_reset_strategy),
            traffic_limit_bytes = COALESCE($6, traffic_limit_bytes),
            plan_traffic_limit_bytes = COALESCE($7,
                CASE WHEN $6 IS NOT NULL AND $6 <> COALESCE(traffic_limit_bytes, 0) THEN $6 ELSE plan_traffic_limit_bytes END),
            note = COALESCE($8, note),
            last_traffic_reset_at = CASE WHEN $9 THEN $10 ELSE last_traffic_reset_at END,
            auto_traffic_reset = COALESCE($11, auto_traffic_reset),
            password = COALESCE($12, password)
         WHERE id = $1",
    )
    .bind(&id)
    .bind(Some(req.status.as_str()).filter(|s| !s.is_empty()))
    .bind(req.expire_at.is_some())
    .bind(fmt(req.expire_at.flatten()))
    .bind(Some(req.data_limit_reset_strategy.as_str()).filter(|s| !s.is_empty()))
    .bind(traffic_limit)
    .bind(req.plan_traffic_limit)
    .bind(req.note.as_deref().map(str::trim))
    .bind(req.clear_last_traffic_reset || req.last_traffic_reset_at.is_some())
    .bind(fmt(last_reset))
    .bind(req.auto_traffic_reset)
    .bind(password.as_deref())
    .execute(&mut *tx)
    .await?;
    if password.is_some() {
        // 改密码（含清除）后，自助页已登录的会话全部作废
        sqlx::query("DELETE FROM portal_sessions WHERE user_id = $1").bind(&id).execute(&mut *tx).await?;
    }
    let mut inbounds_changed = match &req.inbound_ids {
        Some(ids) => sync_direct_grants(&mut tx, &id, ids).await?,
        None => false,
    };
    if let Some(groups) = &req.group_ids {
        inbounds_changed |= domain::groups::set_memberships(&mut tx, &id, groups).await?;
    }
    tx.commit().await?;

    // 刚打开自动重置时若已用完流量，立即用有效期换流量，不用等下一次用量入账
    let auto_reset = req.auto_traffic_reset == Some(true) && domain::users::auto_reset_if_limited(&state.db, &id, Utc::now()).await?;
    if !req.status.is_empty() || req.expire_at.is_some() || traffic_limit.is_some() || inbounds_changed || auto_reset {
        state.nodes_changed();
    }
    let user = User::get(&state.db, &id).await?.ok_or_else(user_not_found)?;
    Ok(Json(with_status(&user)))
}

/// 把用户的单独授权调成 selected：多的删、缺的补。来自用户组的授权不动，
/// 所以同一条线路可以同时有单独授权和组授权，退出组后单独授权还在。不存在的入站忽略。返回是否有改动。
async fn sync_direct_grants(tx: &mut PgConnection, user_id: &str, selected: &[String]) -> sqlx::Result<bool> {
    let mut wanted: Vec<Inbound> = Vec::new();
    let mut seen = HashSet::new();
    for ib_id in selected {
        if !seen.insert(ib_id.as_str()) {
            continue;
        }
        if let Some(ib) = Inbound::get(&mut *tx, ib_id).await? {
            wanted.push(ib);
        }
    }
    let wanted_ids: Vec<String> = wanted.iter().map(|ib| ib.id.clone()).collect();
    let removed = sqlx::query("DELETE FROM user_inbounds WHERE user_id = $1 AND group_id = '' AND COALESCE(inbound_id, '') <> ALL($2)")
        .bind(user_id)
        .bind(&wanted_ids)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    let have: HashSet<String> = sqlx::query_scalar("SELECT DISTINCT COALESCE(inbound_id, '') FROM user_inbounds WHERE user_id = $1 AND group_id = ''")
        .bind(user_id)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect();
    let mut added = false;
    for ib in wanted.iter().filter(|ib| !have.contains(&ib.id)) {
        sqlx::query("INSERT INTO user_inbounds (id, user_id, inbound_id, created_at, group_id) VALUES ($1, $2, $3, $4, '')")
            .bind(crate::ids::next_string())
            .bind(user_id)
            .bind(&ib.id)
            .bind(crate::time::now())
            .execute(&mut *tx)
            .await?;
        added = true;
    }
    Ok(removed > 0 || added)
}

// ── 删除 ─────────────────────────────────────────────────────

/// 删用户。授权、账本、订阅访问记录、会话等由外键一起删掉；工单、订单是账目，保留。
async fn remove(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let mut tx = state.db.begin().await?;
    let is_admin: Option<bool> = sqlx::query_scalar("SELECT is_admin FROM users WHERE id = $1 FOR UPDATE").bind(&id).fetch_optional(&mut *tx).await?;
    match is_admin {
        None => return Err(user_not_found()),
        // 删了管理员这一行，初始化接口会重新开放，谁都能抢先设成管理员
        Some(true) => return Err(ApiError::bad("cannot delete admin user")),
        Some(false) => {}
    }
    sqlx::query("DELETE FROM nic_recent WHERE subject = $1").bind(&id).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM users WHERE id = $1").bind(&id).execute(&mut *tx).await?;
    tx.commit().await?;
    state.nodes_changed();
    Ok(Json(json!({ "deleted": true })))
}

// ── 流量、令牌、凭据 ─────────────────────────────────────────

async fn reset_traffic(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let mut tx = state.db.begin().await?;
    if !domain::users::reset_traffic(&mut tx, &id, Utc::now()).await? {
        return Err(user_not_found());
    }
    tx.commit().await?;
    state.nodes_changed();
    Ok(Json(json!({ "ok": true })))
}

/// 换一个订阅令牌，旧的订阅链接随即失效。
async fn regenerate_sub_token(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let token = random_hex(16);
    let n = sqlx::query("UPDATE users SET sub_token = $2 WHERE id = $1").bind(&id).bind(&token).execute(&state.db).await?.rows_affected();
    if n == 0 {
        return Err(user_not_found());
    }
    Ok(Json(json!({ "sub_token": token })))
}

#[derive(Deserialize)]
struct CredentialsRequest {
    #[serde(default)]
    secret: String,
}

/// 改用户的代理密码（AnyTLS 直接用，SS 的用户密钥由它派生），留空则随机生成。
async fn set_credentials(State(state): State<AppState>, Path(id): Path<String>, JsonBody(req): JsonBody<CredentialsRequest>) -> ApiResult<Json<Value>> {
    let secret = match req.secret.trim() {
        "" => random_hex(16),
        s => s.to_string(),
    };
    let n = sqlx::query("UPDATE users SET secret = $2 WHERE id = $1").bind(&id).bind(&secret).execute(&state.db).await?.rows_affected();
    if n == 0 {
        return Err(user_not_found());
    }
    state.nodes_changed();
    Ok(Json(json!({ "secret": secret })))
}

// ── 订阅访问记录、按节点用量 ──────────────────────────────────

#[derive(Deserialize)]
struct LimitQuery {
    limit: Option<String>,
}

#[derive(sqlx::FromRow)]
struct SubLogRow {
    id: i64,
    user_id: String,
    ip: String,
    user_agent: String,
    accessed_at: String,
}

async fn sub_logs(State(state): State<AppState>, Path(id): Path<String>, Query(q): Query<LimitQuery>) -> ApiResult<Json<Value>> {
    let limit = q.limit.and_then(|v| v.parse::<i64>().ok()).filter(|n| (1..=MAX_SUB_LOGS).contains(n)).unwrap_or(DEFAULT_SUB_LOGS);
    let rows: Vec<SubLogRow> = sqlx::query_as(
        "SELECT id, COALESCE(user_id, '') AS user_id, COALESCE(ip, '') AS ip, COALESCE(user_agent, '') AS user_agent,
            COALESCE(accessed_at, '') AS accessed_at
         FROM sub_access_logs WHERE user_id = $1 ORDER BY id DESC LIMIT $2",
    )
    .bind(&id)
    .bind(limit)
    .fetch_all(&state.db)
    .await?;
    let logs: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let at = crate::time::parse(&r.accessed_at).unwrap_or_else(crate::time::zero);
            json!({ "id": r.id, "user_id": r.user_id, "ip": r.ip, "user_agent": r.user_agent, "accessed_at": crate::time::format(at) })
        })
        .collect();
    Ok(Json(json!({ "logs": logs })))
}

#[derive(sqlx::FromRow)]
struct NodeUsageRow {
    node_id: String,
    node_name: String,
    upload_bytes: i64,
    download_bytes: i64,
    raw_upload_bytes: i64,
    raw_download_bytes: i64,
}

/// 用户在各节点的累计用量（自上次重置起），计费流量多的在前；节点已删时名称用节点 id。
async fn node_usage(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let rows: Vec<NodeUsageRow> = sqlx::query_as(
        "SELECT d.node_id, COALESCE(MAX(n.name), '') AS node_name,
            SUM(d.billed_up)::int8 AS upload_bytes, SUM(d.billed_down)::int8 AS download_bytes,
            SUM(d.up_bytes)::int8 AS raw_upload_bytes, SUM(d.down_bytes)::int8 AS raw_download_bytes
         FROM usage_daily d LEFT JOIN nodes n ON n.id = d.node_id
         WHERE d.user_id = $1
         GROUP BY d.node_id
         ORDER BY SUM(d.billed_up) + SUM(d.billed_down) DESC, d.node_id",
    )
    .bind(&id)
    .fetch_all(&state.db)
    .await?;
    let usage: Vec<Value> = rows
        .into_iter()
        .filter(|r| r.upload_bytes + r.download_bytes != 0)
        .map(|r| {
            let name = match (r.node_name.is_empty(), r.node_id.is_empty()) {
                (false, _) => r.node_name,
                (true, false) => r.node_id.clone(),
                // 账本启用前补记的历史用量
                (true, true) => "历史（无节点明细）".to_string(),
            };
            json!({
                "node_id": r.node_id,
                "node_name": name,
                "upload_bytes": r.upload_bytes,
                "download_bytes": r.download_bytes,
                "total_bytes": r.upload_bytes + r.download_bytes,
                "raw_upload_bytes": r.raw_upload_bytes,
                "raw_download_bytes": r.raw_download_bytes,
                "raw_total_bytes": r.raw_upload_bytes + r.raw_download_bytes,
            })
        })
        .collect();
    Ok(Json(json!({ "usage": usage })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nullable_time_fields() {
        let r: UpdateRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(r.expire_at, None);
        let r: UpdateRequest = serde_json::from_str(r#"{"expire_at": null}"#).unwrap();
        assert_eq!(r.expire_at, Some(None));
        let r: UpdateRequest = serde_json::from_str(r#"{"expire_at": "2027-01-15T00:00:00.000Z"}"#).unwrap();
        assert_eq!(r.expire_at.flatten().map(crate::time::format).as_deref(), Some("2027-01-15T00:00:00Z"));
        assert!(serde_json::from_str::<UpdateRequest>(r#"{"expire_at": "soon"}"#).is_err());
    }
}
