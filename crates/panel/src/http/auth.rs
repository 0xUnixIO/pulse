//! 管理员登录。管理员是 `users` 表里 `is_admin` 的那一行；登录后拿到的令牌存在 `sessions` 表，
//! 前端放在 `Authorization: Bearer` 里。行为与 Go 面板相同。

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::{ApiError, ApiResult};
use crate::http::ClientIp;
use crate::state::AppState;

/// bcrypt 只看前 72 字节，更长的密码直接拒绝。
/// bcrypt 只看前 72 字节，更长的密码直接拒绝，免得用户以为后面的字符有用。
pub const MAX_PASSWORD: usize = 72;
const BCRYPT_COST: u32 = 12;

pub fn public_routes() -> Router<AppState> {
    Router::new().route("/v1/auth/login", post(login)).route("/v1/auth/setup-status", get(setup_status)).route("/v1/auth/setup", post(setup))
}

pub fn admin_routes() -> Router<AppState> {
    Router::new().route("/v1/auth/logout", post(logout)).route("/v1/auth/me", get(me)).route("/v1/auth/credentials", put(change_credentials))
}

/// 已登录的管理员。用作提取器即要求登录。
pub struct Admin {
    pub username: String,
    pub token: String,
}

impl FromRequestParts<AppState> for Admin {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let token = parts
            .headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .ok_or(ApiError::Unauthorized)?;
        let username: Option<String> = sqlx::query_scalar("SELECT username FROM sessions WHERE token = $1").bind(&token).fetch_optional(&state.db).await?;
        username.map(|username| Self { username, token }).ok_or(ApiError::Unauthorized)
    }
}

struct AdminRow {
    id: String,
    username: String,
    hash: String,
}

async fn admin_row(state: &AppState) -> ApiResult<Option<AdminRow>> {
    let row: Option<(String, Option<String>, String)> =
        sqlx::query_as("SELECT id, username, password FROM users WHERE is_admin = TRUE LIMIT 1").fetch_optional(&state.db).await?;
    Ok(row.map(|(id, username, hash)| AdminRow { id, username: username.unwrap_or_default(), hash }))
}

async fn bcrypt_verify(password: String, hash: String) -> bool {
    tokio::task::spawn_blocking(move || bcrypt::verify(password, &hash).unwrap_or(false)).await.unwrap_or(false)
}

pub async fn bcrypt_hash(password: String) -> ApiResult<String> {
    tokio::task::spawn_blocking(move || bcrypt::hash(password, BCRYPT_COST))
        .await
        .map_err(ApiError::internal)?
        .map_err(|_| ApiError::Internal("hash failed".into()))
}

pub fn random_hex(bytes: usize) -> String {
    let buf: Vec<u8> = (0..bytes).map(|_| rand::random::<u8>()).collect();
    hex::encode(buf)
}

#[derive(Deserialize)]
struct LoginRequest {
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
}

async fn login(State(state): State<AppState>, ClientIp(ip): ClientIp, body: axum::body::Bytes) -> ApiResult<Json<Value>> {
    if state.login_limiter.locked(&ip) {
        return Err(ApiError::TooManyRequests("too many failed attempts, try later".into()));
    }
    let req: LoginRequest = serde_json::from_slice(&body).map_err(|_| ApiError::bad("invalid json body"))?;
    let admin = admin_row(&state).await?;
    let ok = match admin {
        Some(a) if a.username == req.username && req.password.len() <= MAX_PASSWORD => bcrypt_verify(req.password, a.hash).await,
        _ => false,
    };
    if !ok {
        state.login_limiter.fail(ip);
        return Err(ApiError::UnauthorizedMsg("invalid credentials".into()));
    }
    state.login_limiter.clear(&ip);
    let token = random_hex(32);
    sqlx::query(
        "INSERT INTO sessions (token, username, created_at) VALUES ($1, $2, $3)
         ON CONFLICT(token) DO UPDATE SET username = excluded.username, created_at = excluded.created_at",
    )
    .bind(&token)
    .bind(&req.username)
    .bind(crate::time::format_secs(chrono::Utc::now()))
    .execute(&state.db)
    .await?;
    Ok(Json(json!({ "token": token, "username": req.username })))
}

async fn logout(State(state): State<AppState>, admin: Admin) -> ApiResult<Json<Value>> {
    sqlx::query("DELETE FROM sessions WHERE token = $1").bind(&admin.token).execute(&state.db).await?;
    Ok(Json(json!({ "logged_out": true })))
}

async fn me(admin: Admin) -> Json<Value> {
    Json(json!({ "username": admin.username }))
}

async fn setup_status(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    Ok(Json(json!({ "needs_setup": admin_row(&state).await?.is_none() })))
}

async fn setup(State(state): State<AppState>, body: axum::body::Bytes) -> ApiResult<Json<Value>> {
    if admin_row(&state).await?.is_some() {
        return Err(ApiError::Forbidden("admin already exists".into()));
    }
    let req: LoginRequest = serde_json::from_slice(&body).map_err(|_| ApiError::bad("invalid json"))?;
    let username = req.username.trim().to_string();
    if username.is_empty() || req.password.is_empty() {
        return Err(ApiError::bad("username and password required"));
    }
    if req.password.len() > MAX_PASSWORD {
        return Err(ApiError::bad("password too long"));
    }
    let hash = bcrypt_hash(req.password).await?;
    // 管理员同时也是一个普通用户（有自己的订阅）。
    sqlx::query(
        "INSERT INTO users (id, username, status, data_limit_reset_strategy, created_at, sub_token, secret, password, is_admin)
         VALUES ($1, $2, 'active', 'no_reset', $3, $4, $5, $6, TRUE)",
    )
    .bind(crate::ids::next_string())
    .bind(&username)
    .bind(crate::time::now())
    .bind(random_hex(16))
    .bind(random_hex(16))
    .bind(&hash)
    .execute(&state.db)
    .await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct CredentialsRequest {
    #[serde(default)]
    username: String,
    #[serde(default)]
    old_password: String,
    #[serde(default)]
    new_password: String,
}

async fn change_credentials(State(state): State<AppState>, _: Admin, body: axum::body::Bytes) -> ApiResult<Json<Value>> {
    let req: CredentialsRequest = serde_json::from_slice(&body).map_err(|_| ApiError::bad("invalid json"))?;
    let admin = admin_row(&state).await?.ok_or(ApiError::Internal("admin not found".into()))?;
    if !bcrypt_verify(req.old_password, admin.hash).await {
        // 不用 401：401 表示登录失效，前端会退出登录；这里只是表单填错了
        return Err(ApiError::bad("invalid current password"));
    }
    let mut changed = false;
    if !req.new_password.is_empty() {
        if req.new_password.len() > MAX_PASSWORD {
            return Err(ApiError::bad("password too long"));
        }
        let hash = bcrypt_hash(req.new_password).await?;
        sqlx::query("UPDATE users SET password = $1 WHERE id = $2").bind(hash).bind(&admin.id).execute(&state.db).await?;
        changed = true;
    }
    let username = req.username.trim();
    if !username.is_empty() && username != admin.username {
        sqlx::query("UPDATE users SET username = $1 WHERE id = $2").bind(username).bind(&admin.id).execute(&state.db).await?;
        changed = true;
    }
    if changed {
        // 改了用户名或密码，所有已登录的会话都要重新登录。
        sqlx::query("DELETE FROM sessions").execute(&state.db).await?;
    }
    Ok(Json(json!({ "ok": true })))
}

/// 登录失败计数：10 分钟内失败 10 次锁 15 分钟，进程重启清零（与 Go 相同）。
/// 管理员登录按来源 IP 计，用户自助页按账号计。
pub struct LoginLimiter<K = IpAddr> {
    failures: Mutex<HashMap<K, (u32, Instant)>>,
}

impl<K> Default for LoginLimiter<K> {
    fn default() -> Self {
        Self { failures: Mutex::new(HashMap::new()) }
    }
}

const MAX_FAILURES: u32 = 10;
const WINDOW: Duration = Duration::from_secs(600);
pub const LOCK: Duration = Duration::from_secs(900);

impl<K: std::hash::Hash + Eq> LoginLimiter<K> {
    pub fn locked(&self, key: &K) -> bool {
        self.locked_at(key, Instant::now())
    }

    pub fn locked_at(&self, key: &K, now: Instant) -> bool {
        let mut m = self.failures.lock();
        match m.get(key) {
            Some(&(_, until)) if now > until => {
                m.remove(key);
                false
            }
            Some(&(n, _)) => n >= MAX_FAILURES,
            None => false,
        }
    }

    pub fn fail(&self, key: K) {
        self.fail_at(key, Instant::now());
    }

    pub fn fail_at(&self, key: K, now: Instant) {
        let mut m = self.failures.lock();
        let e = m.entry(key).or_insert((0, now + WINDOW));
        if now > e.1 {
            *e = (0, now + WINDOW);
        }
        e.0 += 1;
        if e.0 >= MAX_FAILURES {
            e.1 = now + LOCK;
        }
    }

    pub fn clear(&self, key: &K) {
        self.failures.lock().remove(key);
    }

    pub fn is_empty(&self) -> bool {
        self.failures.lock().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locks_after_ten_failures() {
        let l = LoginLimiter::default();
        let ip: IpAddr = "1.2.3.4".parse().unwrap();
        for _ in 0..9 {
            l.fail(ip);
        }
        assert!(!l.locked(&ip));
        l.fail(ip);
        assert!(l.locked(&ip));
        l.clear(&ip);
        assert!(!l.locked(&ip));
    }
}
