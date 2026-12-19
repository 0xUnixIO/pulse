mod common;

use axum::http::StatusCode;
use chrono::{DateTime, TimeDelta, Utc};
use common::TestApp;
use serde_json::{Value, json};

async fn log(app: &TestApp, node: &str, user: &str, dest: &str, at: DateTime<Utc>) {
    sqlx::query("INSERT INTO access_logs (node_id, username, source_ip, source_port, destination, protocol, created_at) VALUES ($1, $2, '1.2.3.4', '5555', $3, 'tcp', $4)")
        .bind(node)
        .bind(user)
        .bind(dest)
        .bind(at)
        .execute(&app.db.pool)
        .await
        .unwrap();
}

fn enc(t: DateTime<Utc>) -> String {
    // 前端用 encodeURIComponent(new Date().toISOString())
    t.format("%Y-%m-%dT%H%%3A%M%%3A%S.000Z").to_string()
}

fn dests(v: &Value) -> Vec<&str> {
    v["entries"].as_array().unwrap().iter().map(|e| e["destination"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn audit_requires_admin() {
    let app = TestApp::new().await;
    for p in ["/v1/audit/logs", "/v1/audit/count", "/v1/audit/users"] {
        assert_eq!(app.get(p).await.0, StatusCode::UNAUTHORIZED, "{p}");
    }
}

#[tokio::test]
async fn logs_filters_and_order() {
    let app = TestApp::new().await.admin().await;
    let now = Utc::now();
    log(&app, "n1", "alice@@@in-1", "a.com:443", now - TimeDelta::minutes(10)).await;
    log(&app, "n2", "alice@@@in-2", "b.com:443", now - TimeDelta::minutes(5)).await;
    log(&app, "n1", "bob@@@in-1", "c.com:443", now - TimeDelta::minutes(1)).await;
    log(&app, "n1", "alice", "old.com:443", now - TimeDelta::hours(3)).await;
    log(&app, "n1", "alicex@@@in-1", "x.com:443", now - TimeDelta::minutes(2)).await;

    let (s, v) = app.get("/v1/audit/logs").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(dests(&v), ["c.com:443", "x.com:443", "b.com:443", "a.com:443", "old.com:443"]);
    let e = &v["entries"][0];
    assert_eq!((e["node_id"].as_str(), e["username"].as_str(), e["source_port"].as_str()), (Some("n1"), Some("bob@@@in-1"), Some("5555")));
    assert!(e["id"].is_i64() && e["created_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!((e["outcome"].as_str(), e["network"].as_str()), (Some(""), Some("")));

    let since = enc(now - TimeDelta::hours(1));
    let until = enc(now + TimeDelta::minutes(1));
    let v = app.get(&format!("/v1/audit/logs?since={since}&until={until}&username=alice")).await.1;
    assert_eq!(dests(&v), ["b.com:443", "a.com:443"]);
    let v = app.get(&format!("/v1/audit/logs?since={since}&node_id=n1")).await.1;
    assert_eq!(dests(&v), ["c.com:443", "x.com:443", "a.com:443"]);
    // 只有用户名、不带时间：也能查到更早的
    let v = app.get("/v1/audit/logs?username=alice").await.1;
    assert_eq!(dests(&v), ["b.com:443", "a.com:443", "old.com:443"]);
    // 时间格式不对当作没传
    assert_eq!(dests(&app.get("/v1/audit/logs?since=yesterday").await.1).len(), 5);
    // 分页
    assert_eq!(dests(&app.get("/v1/audit/logs?limit=2&offset=1").await.1), ["x.com:443", "b.com:443"]);
    assert_eq!(app.get("/v1/audit/logs?username=nobody").await.1, json!({"entries": []}));
}

#[tokio::test]
async fn count_and_users() {
    let app = TestApp::new().await.admin().await;
    assert_eq!(app.get("/v1/audit/count").await.1, json!({"count": 0}));
    assert_eq!(app.get("/v1/audit/users").await.1, json!({"users": []}));

    let now = Utc::now();
    log(&app, "n1", "carol@@@in-1", "a", now).await;
    log(&app, "n1", "carol@@@in-2", "a", now).await;
    log(&app, "n1", "alice@@@in-1", "a", now - TimeDelta::hours(2)).await;
    log(&app, "n1", "bob", "a", now).await;
    log(&app, "n1", "dave@@@in-1", "a", now - TimeDelta::hours(30)).await;
    log(&app, "n1", "dave@@@in-1", "a", now - TimeDelta::hours(25)).await;

    assert_eq!(app.get("/v1/audit/count").await.1, json!({"count": 6}));
    // 24 小时内出现过的用户名，去掉 @ 后缀、去重、排序；dave 只有更早的记录
    assert_eq!(app.get("/v1/audit/users").await.1, json!({"users": ["alice", "bob", "carol"]}));
}

#[tokio::test]
async fn cleanup_job_keeps_one_day() {
    let app = TestApp::new().await.admin().await;
    let now = Utc::now();
    log(&app, "n1", "a", "keep", now - TimeDelta::hours(23)).await;
    log(&app, "n1", "a", "drop", now - TimeDelta::hours(25)).await;
    let n = pulse_panel::jobs::content::cleanup_access_logs(&app.db.pool).await.unwrap();
    assert_eq!(n, 1);
    assert_eq!(dests(&app.get("/v1/audit/logs").await.1), ["keep"]);
}
