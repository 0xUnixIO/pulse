//! 系统信息和数据库统计。数据一致性由外键保证（迁移 106 起），不再需要手动清理孤立数据。

use std::collections::BTreeMap;
use std::time::Instant;

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use serde_json::{Value, json};

use crate::error::ApiResult;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new().route("/v1/system/info", get(info)).route("/v1/system/db/stats", get(db_stats))
}

pub fn public_routes() -> Router<AppState> {
    Router::new()
}

/// 前端只用 version；用户统计在 /v1/stats，流量图表在 Grafana。
async fn info() -> Json<Value> {
    Json(json!({ "name": "pulse-panel", "description": "pulse panel", "version": env!("CARGO_PKG_VERSION") }))
}

#[derive(Serialize)]
struct DbStats {
    size_bytes: i64,
    ping_latency_ms: f64,
    /// 每张表的行数（精确计数）。
    tables: BTreeMap<String, i64>,
}

async fn db_stats(State(state): State<AppState>) -> ApiResult<Json<DbStats>> {
    let size: i64 = sqlx::query_scalar("SELECT pg_database_size(current_database())").fetch_one(&state.db).await?;
    let start = Instant::now();
    sqlx::query("SELECT 1").execute(&state.db).await?;
    let ping = start.elapsed().as_micros() as f64 / 1000.0;
    // 表名取自系统目录，用 %I 引用；计数在一条语句里完成
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT table_name::text,
                (xpath('/row/c/text()', query_to_xml(format('SELECT count(*) AS c FROM public.%I', table_name), false, true, '')))[1]::text::int8
         FROM information_schema.tables WHERE table_schema = 'public' AND table_type = 'BASE TABLE'",
    )
    .fetch_all(&state.db)
    .await?;
    Ok(Json(DbStats { size_bytes: size, ping_latency_ms: ping, tables: rows.into_iter().collect() }))
}
