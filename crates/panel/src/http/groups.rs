//! 用户组：组里的成员自动获得组内入站的授权（user_inbounds 里带 group_id 的记录）。

use std::collections::{BTreeSet, HashMap};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;

use crate::domain::{self, split_ids};
use crate::error::{ApiError, ApiResult};
use crate::http::JsonBody;
use crate::state::AppState;

/// 管理后台接口（要管理员登录）。
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/user-groups", get(list).post(create))
        .route("/v1/user-groups/{id}", put(update).delete(remove))
        .route("/v1/user-groups/{id}/members", get(members).post(add_member))
        .route("/v1/user-groups/{id}/members/{uid}", delete(remove_member))
        .route("/v1/user-groups/{id}/sync", post(sync))
}

/// 公开接口（不要管理员登录）。
pub fn public_routes() -> Router<AppState> {
    Router::new()
}

#[derive(Serialize, sqlx::FromRow)]
struct Group {
    id: String,
    name: String,
    remark: String,
    /// 逗号分隔的入站 id。
    inbound_ids: String,
}

fn group_not_found() -> ApiError {
    ApiError::not_found("user group not found")
}

async fn get_group(db: &mut PgConnection, id: &str) -> ApiResult<Group> {
    sqlx::query_as("SELECT id, name, remark, inbound_ids FROM user_groups WHERE id = $1").bind(id).fetch_optional(db).await?.ok_or_else(group_not_found)
}

/// 组里还在的成员（成员表里已删用户的残留不算）。
async fn member_ids(db: &mut PgConnection, group_id: &str) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("SELECT m.user_id FROM user_group_members m JOIN users u ON u.id = m.user_id WHERE m.group_id = $1 ORDER BY m.user_id")
        .bind(group_id)
        .fetch_all(db)
        .await
}

/// 按组的入站列表重建所有成员来自该组的授权，返回涉及的节点。
async fn sync_all(tx: &mut PgConnection, group: &Group) -> sqlx::Result<(usize, BTreeSet<String>)> {
    let inbound_ids = split_ids(&group.inbound_ids);
    let members = member_ids(&mut *tx, &group.id).await?;
    let mut nodes = BTreeSet::new();
    for uid in &members {
        nodes.extend(domain::groups::sync_member(&mut *tx, &group.id, uid, &inbound_ids).await?);
    }
    nodes.remove("");
    Ok((members.len(), nodes))
}

#[derive(Serialize)]
struct ListItem {
    #[serde(flatten)]
    group: Group,
    member_count: usize,
    member_ids: Vec<String>,
}

async fn list(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let groups: Vec<Group> = sqlx::query_as("SELECT id, name, remark, inbound_ids FROM user_groups ORDER BY name").fetch_all(&state.db).await?;
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT m.group_id, m.user_id FROM user_group_members m JOIN users u ON u.id = m.user_id ORDER BY m.user_id")
            .fetch_all(&state.db)
            .await?;
    let mut by_group: HashMap<String, Vec<String>> = HashMap::new();
    for (gid, uid) in rows {
        by_group.entry(gid).or_default().push(uid);
    }
    let items: Vec<ListItem> = groups
        .into_iter()
        .map(|group| {
            let member_ids = by_group.remove(&group.id).unwrap_or_default();
            ListItem { member_count: member_ids.len(), member_ids, group }
        })
        .collect();
    Ok(Json(json!({ "user_groups": items })))
}

#[derive(Deserialize)]
struct GroupRequest {
    #[serde(default)]
    name: String,
    #[serde(default)]
    remark: String,
    #[serde(default)]
    inbound_ids: String,
}

impl GroupRequest {
    fn into_group(self, id: String) -> ApiResult<Group> {
        let name = self.name.trim().to_string();
        if name.is_empty() {
            return Err(ApiError::bad("name is required"));
        }
        Ok(Group { id, name, remark: self.remark.trim().to_string(), inbound_ids: split_ids(&self.inbound_ids).join(",") })
    }
}

async fn create(State(state): State<AppState>, JsonBody(req): JsonBody<GroupRequest>) -> ApiResult<(StatusCode, Json<Group>)> {
    let g = req.into_group(crate::ids::next_string())?;
    sqlx::query("INSERT INTO user_groups (id, name, remark, inbound_ids) VALUES ($1, $2, $3, $4)")
        .bind(&g.id)
        .bind(&g.name)
        .bind(&g.remark)
        .bind(&g.inbound_ids)
        .execute(&state.db)
        .await?;
    Ok((StatusCode::CREATED, Json(g)))
}

/// 改组；入站列表变了要同步给所有成员，所以每次都重建成员的组授权。
async fn update(State(state): State<AppState>, Path(id): Path<String>, JsonBody(req): JsonBody<GroupRequest>) -> ApiResult<Json<Group>> {
    let g = req.into_group(id)?;
    let mut tx = state.db.begin().await?;
    let n = sqlx::query("UPDATE user_groups SET name = $2, remark = $3, inbound_ids = $4 WHERE id = $1")
        .bind(&g.id)
        .bind(&g.name)
        .bind(&g.remark)
        .bind(&g.inbound_ids)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(group_not_found());
    }
    sync_all(&mut tx, &g).await?;
    tx.commit().await?;
    state.nodes_changed();
    Ok(Json(g))
}

/// 删组，连同成员关系和成员来自该组的授权。
async fn remove(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let mut tx = state.db.begin().await?;
    let n = sqlx::query("DELETE FROM user_groups WHERE id = $1").bind(&id).execute(&mut *tx).await?.rows_affected();
    if n == 0 {
        return Err(group_not_found());
    }
    sqlx::query("DELETE FROM user_inbounds WHERE group_id = $1").bind(&id).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM user_group_members WHERE group_id = $1").bind(&id).execute(&mut *tx).await?;
    tx.commit().await?;
    state.nodes_changed();
    Ok(Json(json!({ "deleted": true })))
}

#[derive(Serialize, sqlx::FromRow)]
struct Member {
    user_id: String,
    username: String,
}

async fn members(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let mut conn = state.db.acquire().await?;
    get_group(&mut conn, &id).await?;
    let list: Vec<Member> = sqlx::query_as(
        "SELECT m.user_id, COALESCE(u.username, '') AS username
         FROM user_group_members m JOIN users u ON u.id = m.user_id WHERE m.group_id = $1 ORDER BY m.user_id",
    )
    .bind(&id)
    .fetch_all(&mut *conn)
    .await?;
    Ok(Json(json!({ "members": list })))
}

#[derive(Deserialize)]
struct MemberRequest {
    #[serde(default)]
    user_id: String,
}

async fn add_member(State(state): State<AppState>, Path(id): Path<String>, JsonBody(req): JsonBody<MemberRequest>) -> ApiResult<(StatusCode, Json<Value>)> {
    let mut tx = state.db.begin().await?;
    get_group(&mut tx, &id).await?;
    if req.user_id.is_empty() {
        return Err(ApiError::bad("user_id is required"));
    }
    let exists: Option<String> = sqlx::query_scalar("SELECT id FROM users WHERE id = $1").bind(&req.user_id).fetch_optional(&mut *tx).await?;
    if exists.is_none() {
        return Err(ApiError::not_found("user not found"));
    }
    domain::groups::add_member(&mut tx, &req.user_id, std::slice::from_ref(&id)).await?;
    tx.commit().await?;
    state.nodes_changed();
    Ok((StatusCode::CREATED, Json(json!({ "added": true }))))
}

async fn remove_member(State(state): State<AppState>, Path((id, uid)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    let mut tx = state.db.begin().await?;
    let revoked = domain::groups::remove_member(&mut tx, &uid, &id).await?;
    tx.commit().await?;
    if revoked {
        state.nodes_changed();
    }
    Ok(Json(json!({ "removed": true })))
}

async fn sync(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let mut tx = state.db.begin().await?;
    let g = get_group(&mut tx, &id).await?;
    let (members, nodes) = sync_all(&mut tx, &g).await?;
    tx.commit().await?;
    state.nodes_changed();
    Ok(Json(json!({ "synced_members": members, "affected_nodes": nodes })))
}
