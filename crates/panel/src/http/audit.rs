//! 访问审计日志查询（`/v1/audit/logs`、`/count`、`/users`）。日志由节点上报写入，只留一天。
//!
//! access_logs 线上约 30 万行：查询都走 created_at / username 索引，单次最多返回 500 条。

use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;

use crate::error::ApiResult;
use crate::state::AppState;

const MAX_LIMIT: i64 = 500;

pub fn routes() -> Router<AppState> {
    Router::new().route("/v1/audit/logs", get(logs)).route("/v1/audit/count", get(count)).route("/v1/audit/users", get(users))
}

pub fn public_routes() -> Router<AppState> {
    Router::new()
}

#[derive(Serialize, FromRow)]
struct Entry {
    id: i64,
    node_id: String,
    username: String,
    source_ip: String,
    source_port: String,
    /// tcp / udp
    network: String,
    destination: String,
    remote_ip: String,
    /// direct（已转发）、block（被规则拦下）、failed（连不上目标）、rejected（拒绝）
    outcome: String,
    protocol: String,
    inbound_tag: String,
    #[serde(with = "crate::time::go")]
    created_at: DateTime<Utc>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct LogsQuery {
    node_id: String,
    /// 按 `@` 前的用户名匹配（节点上报的是 `用户名@...`）。
    username: String,
    since: String,
    until: String,
    limit: Option<i64>,
    offset: Option<i64>,
}

/// RFC3339；格式不对时当作没传。
fn time_param(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s.trim()).ok().map(|t| t.with_timezone(&Utc))
}

async fn logs(State(state): State<AppState>, Query(q): Query<LogsQuery>) -> ApiResult<Json<Value>> {
    let mut sql = String::from(
        "SELECT id, node_id, username, source_ip, source_port, network, destination, remote_ip, outcome, protocol, inbound_tag, created_at
         FROM access_logs WHERE TRUE",
    );
    let mut n = 0;
    let mut next = |sql: &mut String, cond: &str| {
        n += 1;
        sql.push_str(&cond.replace('?', &format!("${n}")));
    };
    let (since, until) = (time_param(&q.since), time_param(&q.until));
    if !q.node_id.is_empty() {
        next(&mut sql, " AND node_id = ?");
    }
    if !q.username.is_empty() {
        next(&mut sql, " AND split_part(username, '@', 1) = ?");
    }
    if since.is_some() {
        next(&mut sql, " AND created_at >= ?");
    }
    if until.is_some() {
        next(&mut sql, " AND created_at <= ?");
    }
    next(&mut sql, " ORDER BY created_at DESC, id DESC LIMIT ?");
    next(&mut sql, " OFFSET ?");

    let mut query = sqlx::query_as::<_, Entry>(sqlx::AssertSqlSafe(sql));
    if !q.node_id.is_empty() {
        query = query.bind(&q.node_id);
    }
    if !q.username.is_empty() {
        query = query.bind(&q.username);
    }
    if let Some(t) = since {
        query = query.bind(t);
    }
    if let Some(t) = until {
        query = query.bind(t);
    }
    let limit = q.limit.filter(|&l| l > 0).map_or(MAX_LIMIT, |l| l.min(MAX_LIMIT));
    let offset = q.offset.unwrap_or(0).max(0);
    let entries = query.bind(limit).bind(offset).fetch_all(&state.db).await?;
    Ok(Json(json!({ "entries": entries })))
}

async fn count(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM access_logs").fetch_one(&state.db).await?;
    Ok(Json(json!({ "count": n })))
}

/// 最近 24 小时出现过的用户名（`@` 前部分），去重排序。
/// 用递归 CTE 沿 username 索引逐个跳到下一个不同的值，代价随不同用户名的个数增长，而不是随行数。
async fn users(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let since = Utc::now() - chrono::TimeDelta::hours(24);
    let users: Vec<String> = sqlx::query_scalar(
        "WITH RECURSIVE names AS (
             (SELECT username FROM access_logs ORDER BY username LIMIT 1)
             UNION ALL
             SELECT (SELECT a.username FROM access_logs a WHERE a.username > n.username ORDER BY a.username LIMIT 1)
             FROM names n WHERE n.username IS NOT NULL
         )
         SELECT DISTINCT split_part(username, '@', 1) AS u FROM names
         WHERE username IS NOT NULL
           AND EXISTS (SELECT 1 FROM access_logs a WHERE a.username = names.username AND a.created_at >= $1)
         ORDER BY u",
    )
    .bind(since)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(json!({ "users": users })))
}
