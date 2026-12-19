mod common;

use axum::http::{Method, StatusCode};
use common::TestApp;
use serde_json::json;

async fn exec(app: &TestApp, sql: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string())).execute(&app.db.pool).await.unwrap();
}

async fn count(app: &TestApp, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string())).fetch_one(&app.db.pool).await.unwrap()
}

#[tokio::test]
async fn endpoints_require_admin() {
    let app = TestApp::new().await;
    for (m, p) in [(Method::GET, "/v1/system/info"), (Method::GET, "/v1/system/db/stats")] {
        assert_eq!(app.call(m.clone(), p, Some(json!({}))).await.0, StatusCode::UNAUTHORIZED, "{m} {p}");
    }
    // 已删除的接口
    let app = app.admin().await;
    assert_eq!(app.call(Method::POST, "/v1/system/db/query", Some(json!({"sql": "SELECT 1"}))).await.0, StatusCode::NOT_FOUND);
    assert_eq!(app.call(Method::POST, "/v1/system/db/cleanup", None).await.0, StatusCode::NOT_FOUND, "一致性交给外键");
}

#[tokio::test]
async fn info_has_version() {
    let app = TestApp::new().await.admin().await;
    let (s, v) = app.get("/v1/system/info").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(v["name"], "pulse-panel");
}

#[tokio::test]
async fn removed_log_retention_endpoints() {
    // 日流量明细合并进账本后不再按天数清理（流量重置时清掉本周期以前的），设置接口已删除
    let app = TestApp::new().await.admin().await;
    assert_eq!(app.get("/v1/settings/logs").await.0, StatusCode::NOT_FOUND);
    assert_eq!(app.call(Method::POST, "/v1/system/logs/cleanup", None).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn db_stats_counts_every_table() {
    let app = TestApp::new().await.admin().await;
    exec(&app, "CREATE TABLE \"odd name\" (id int); INSERT INTO \"odd name\" VALUES (1), (2), (3);").await;
    exec(&app, "INSERT INTO nodes (id, name) VALUES ('n1', 'a'), ('n2', 'b')").await;
    let (s, v) = app.get("/v1/system/db/stats").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["size_bytes"].as_i64().unwrap() > 0);
    assert!(v["ping_latency_ms"].as_f64().unwrap() >= 0.0);
    let tables = v["tables"].as_object().unwrap();
    assert_eq!((tables["nodes"].as_i64(), tables["users"].as_i64(), tables["odd name"].as_i64()), (Some(2), Some(1), Some(3)));
    assert!(tables.contains_key("usage_daily"));
}

#[tokio::test]
async fn foreign_keys_keep_data_consistent() {
    let app = TestApp::new().await.admin().await;
    exec(
        &app,
        "INSERT INTO users (id, username) VALUES ('u1', 'alice');
         INSERT INTO nodes (id, name) VALUES ('n1', 'a'), ('n2', 'b');
         INSERT INTO inbounds (id, node_id, protocol, tag, port, method) VALUES ('i1', 'n1', 'shadowsocks', 't1', 8388, 'x');
         INSERT INTO inbounds (id, node_id, protocol, tag, port, relay_to) VALUES ('i2', 'n2', 'anytls', 't2', 0, 'n1');
         INSERT INTO hosts (id, inbound_id, address, port) VALUES ('h1', 'i1', 'a.x', 8388);
         INSERT INTO user_inbounds (id, user_id, inbound_id) VALUES ('a1', 'u1', 'i1');
         INSERT INTO user_host_exclusions (user_id, host_id) VALUES ('u1', 'h1');
         INSERT INTO node_domains (id, node_id, cf_domain_id, fqdn) VALUES ('d1', 'n1', 'c', 'a.x');
         INSERT INTO usage_daily (date, node_id, user_id, kind, billed_up) VALUES ('2026-12-18', 'n1', 'u1', 'user', 7);",
    )
    .await;
    // 指向不存在的记录：直接拒绝
    for bad in [
        "INSERT INTO inbounds (id, node_id, protocol, tag, port) VALUES ('x', 'gone', 'anytls', 'x', 0)",
        "INSERT INTO user_inbounds (id, user_id, inbound_id) VALUES ('x', 'u1', 'gone')",
        "INSERT INTO hosts (id, inbound_id, address, port) VALUES ('x', 'gone', 'a', 1)",
    ] {
        assert!(sqlx::raw_sql(sqlx::AssertSqlSafe(bad.to_string())).execute(&app.db.pool).await.is_err(), "{bad}");
    }
    // 中转指向的落地节点删不掉
    assert!(sqlx::raw_sql("DELETE FROM nodes WHERE id = 'n1'").execute(&app.db.pool).await.is_err());
    exec(&app, "UPDATE inbounds SET relay_to = NULL WHERE id = 'i2'; DELETE FROM nodes WHERE id = 'n1'").await;
    // 入站、接入地址、授权、排除记录跟着删；域名改为未匹配；账本保留
    for (sql, n) in [
        ("SELECT COUNT(*) FROM inbounds WHERE id = 'i1'", 0),
        ("SELECT COUNT(*) FROM hosts", 0),
        ("SELECT COUNT(*) FROM user_inbounds", 0),
        ("SELECT COUNT(*) FROM user_host_exclusions", 0),
        ("SELECT COUNT(*) FROM node_domains WHERE node_id IS NULL", 1),
        ("SELECT COUNT(*) FROM usage_daily", 1),
    ] {
        assert_eq!(count(&app, sql).await, n, "{sql}");
    }
    exec(&app, "DELETE FROM users WHERE id = 'u1'").await;
    assert_eq!(count(&app, "SELECT COUNT(*) FROM usage_daily").await, 0, "账本跟着用户删");
}
