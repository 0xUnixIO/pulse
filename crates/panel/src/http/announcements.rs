//! 公告：管理员增删改、激活（同时只有一条激活），用户自助页展示激活的那条和历史公告。

use axum::extract::{Path, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, SubsecRound, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgExecutor;

use crate::error::{ApiError, ApiResult};
use crate::http::JsonBody;
use crate::state::AppState;

/// 管理后台接口（要管理员登录）。
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/announcements", get(list).post(create))
        .route("/v1/announcements/{id}", put(update).delete(remove))
        .route("/v1/announcements/{id}/activate", post(activate))
        .route("/v1/announcements/{id}/disable", post(disable))
}

/// 公开接口（不要管理员登录）。
pub fn public_routes() -> Router<AppState> {
    Router::new()
}

#[derive(Clone, Debug, PartialEq, Serialize, sqlx::FromRow)]
pub struct Announcement {
    pub id: String,
    pub title: String,
    /// Markdown。
    pub content: String,
    pub enabled: bool,
    #[serde(with = "crate::time::go")]
    pub created_at: DateTime<Utc>,
    #[serde(with = "crate::time::go")]
    pub updated_at: DateTime<Utc>,
}

// 时间列可为空（从 SQLite 迁来），空时按 Go 的零值时间输出。
const COLUMNS: &str = "id, COALESCE(title, '') AS title, COALESCE(content, '') AS content, COALESCE(enabled, FALSE) AS enabled, \
    COALESCE(created_at, '0001-01-01T00:00:00Z') AS created_at, COALESCE(updated_at, '0001-01-01T00:00:00Z') AS updated_at";

/// 库里存到微秒，返回给前端的时间与之后读出的一致。
fn now() -> DateTime<Utc> {
    Utc::now().trunc_subsecs(6)
}

async fn select(db: impl PgExecutor<'_>, where_sql: &'static str, bind: Option<&str>) -> sqlx::Result<Vec<Announcement>> {
    let sql = format!("SELECT {COLUMNS} FROM announcements WHERE {where_sql}");
    let mut q = sqlx::query_as::<_, Announcement>(sqlx::AssertSqlSafe(sql));
    if let Some(b) = bind {
        q = q.bind(b);
    }
    q.fetch_all(db).await
}

/// 用户自助页用：激活的排最前，其余按创建时间倒序（前端把未激活的当历史公告）。
pub async fn for_portal(db: impl PgExecutor<'_>) -> sqlx::Result<Vec<Announcement>> {
    select(db, "TRUE ORDER BY COALESCE(enabled, FALSE) DESC, created_at DESC", None).await
}

async fn list(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let list = select(&state.db, "TRUE ORDER BY created_at DESC", None).await?;
    Ok(Json(json!({ "announcements": list })))
}

#[derive(Deserialize)]
struct Body {
    #[serde(default)]
    title: String,
    #[serde(default)]
    content: String,
}

async fn create(State(state): State<AppState>, JsonBody(b): JsonBody<Body>) -> ApiResult<Json<Announcement>> {
    let now = now();
    let a = Announcement { id: crate::ids::next_string(), title: b.title, content: b.content, enabled: false, created_at: now, updated_at: now };
    sqlx::query("INSERT INTO announcements (id, title, content, enabled, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6)")
        .bind(&a.id)
        .bind(&a.title)
        .bind(&a.content)
        .bind(a.enabled)
        .bind(a.created_at)
        .bind(a.updated_at)
        .execute(&state.db)
        .await?;
    Ok(Json(a))
}

async fn update(State(state): State<AppState>, Path(id): Path<String>, body: axum::body::Bytes) -> ApiResult<Json<Announcement>> {
    // 与 Go 相同：先查是否存在，再解析请求体。
    if select(&state.db, "id = $1", Some(&id)).await?.is_empty() {
        return Err(ApiError::not_found("not found"));
    }
    let b: Body = serde_json::from_slice(&body).map_err(|_| ApiError::bad("invalid json"))?;
    let sql = format!("UPDATE announcements SET title = $2, content = $3, updated_at = $4 WHERE id = $1 RETURNING {COLUMNS}");
    let a = sqlx::query_as::<_, Announcement>(sqlx::AssertSqlSafe(sql))
        .bind(&id)
        .bind(&b.title)
        .bind(&b.content)
        .bind(now())
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| ApiError::not_found("not found"))?;
    Ok(Json(a))
}

async fn remove(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    sqlx::query("DELETE FROM announcements WHERE id = $1").bind(&id).execute(&state.db).await?;
    Ok(Json(json!({ "deleted": true })))
}

/// 激活一条，其余全部停用。
async fn activate(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let now = now();
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE announcements SET enabled = FALSE, updated_at = $1 WHERE COALESCE(enabled, FALSE)").bind(now).execute(&mut *tx).await?;
    let n = sqlx::query("UPDATE announcements SET enabled = TRUE, updated_at = $2 WHERE id = $1").bind(&id).bind(now).execute(&mut *tx).await?.rows_affected();
    // Go 对不存在的 id 也会先把所有公告停用；这里回滚，原来激活的那条保持不变。
    if n == 0 {
        return Err(ApiError::not_found("not found"));
    }
    tx.commit().await?;
    Ok(Json(json!({ "ok": true })))
}

async fn disable(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    sqlx::query("UPDATE announcements SET enabled = FALSE, updated_at = $2 WHERE id = $1").bind(&id).bind(now()).execute(&state.db).await?;
    Ok(Json(json!({ "ok": true })))
}
