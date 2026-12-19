mod common;

use axum::http::{Method, StatusCode};
use common::TestApp;
use serde_json::{Value, json};

fn enabled(v: &Value) -> Vec<(String, bool)> {
    v["announcements"].as_array().unwrap().iter().map(|a| (a["id"].as_str().unwrap().to_string(), a["enabled"].as_bool().unwrap())).collect()
}

async fn activate(app: &TestApp, id: &str) -> (StatusCode, Value) {
    app.call(Method::POST, &format!("/v1/announcements/{id}/activate"), Some(json!({}))).await
}

#[tokio::test]
async fn admin_endpoints_require_login() {
    let app = TestApp::new().await;
    for (m, p) in [
        (Method::GET, "/v1/announcements"),
        (Method::POST, "/v1/announcements"),
        (Method::PUT, "/v1/announcements/x"),
        (Method::DELETE, "/v1/announcements/x"),
        (Method::POST, "/v1/announcements/x/activate"),
        (Method::POST, "/v1/announcements/x/disable"),
    ] {
        assert_eq!(app.call(m, p, Some(json!({}))).await.0, StatusCode::UNAUTHORIZED, "{p}");
    }
}

#[tokio::test]
async fn crud_and_activation() {
    let app = TestApp::new().await.admin().await;
    assert_eq!(app.get("/v1/announcements").await.1, json!({"announcements": []}));

    let (s, a) = app.call(Method::POST, "/v1/announcements", Some(json!({"title": "A", "content": "**hi**"}))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!((a["title"].as_str(), a["content"].as_str(), a["enabled"].as_bool()), (Some("A"), Some("**hi**"), Some(false)));
    assert!(a["created_at"].is_string() && a["updated_at"].is_string());
    let a_id = a["id"].as_str().unwrap().to_string();
    // 标题可留空
    let (_, b) = app.call(Method::POST, "/v1/announcements", Some(json!({"content": "second"}))).await;
    let b_id = b["id"].as_str().unwrap().to_string();
    assert_eq!(b["title"], "");
    let (s, v) = app.raw(Method::POST, "/v1/announcements", Some(b"nope".to_vec()), "application/json").await;
    assert_eq!((s, String::from_utf8_lossy(&v).contains("invalid json")), (StatusCode::BAD_REQUEST, true));

    // 新的在前；列表与创建时返回的一致
    let list = app.get("/v1/announcements").await.1;
    assert_eq!(list["announcements"][0], b);
    assert_eq!(list["announcements"][1], a);

    // 修改
    let (s, v) = app.call(Method::PUT, "/v1/announcements/nope", Some(json!({"title": "x"}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("not found")));
    let (s, v) = app.raw(Method::PUT, &format!("/v1/announcements/{a_id}"), Some(b"{".to_vec()), "application/json").await;
    assert_eq!((s, String::from_utf8_lossy(&v).contains("invalid json")), (StatusCode::BAD_REQUEST, true));
    let (s, u) = app.call(Method::PUT, &format!("/v1/announcements/{a_id}"), Some(json!({"title": "A2", "content": "new"}))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!((u["id"].as_str(), u["title"].as_str(), u["content"].as_str()), (Some(a_id.as_str()), Some("A2"), Some("new")));
    assert_eq!(u["created_at"], a["created_at"]);

    // 同时只有一条激活
    assert_eq!(activate(&app, &a_id).await.1, json!({"ok": true}));
    assert_eq!(enabled(&app.get("/v1/announcements").await.1), [(b_id.clone(), false), (a_id.clone(), true)]);
    assert_eq!(activate(&app, &b_id).await.1, json!({"ok": true}));
    assert_eq!(enabled(&app.get("/v1/announcements").await.1), [(b_id.clone(), true), (a_id.clone(), false)]);
    // 不存在的 id 不影响当前激活的那条
    let (s, v) = activate(&app, "nope").await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("not found")));
    assert_eq!(enabled(&app.get("/v1/announcements").await.1), [(b_id.clone(), true), (a_id.clone(), false)]);
    // 修改内容不改变激活状态
    app.call(Method::PUT, &format!("/v1/announcements/{b_id}"), Some(json!({"title": "B", "content": "c"}))).await;
    assert_eq!(enabled(&app.get("/v1/announcements").await.1)[0], (b_id.clone(), true));

    let (s, v) = app.call(Method::POST, &format!("/v1/announcements/{b_id}/disable"), Some(json!({}))).await;
    assert_eq!((s, v), (StatusCode::OK, json!({"ok": true})));
    assert_eq!(enabled(&app.get("/v1/announcements").await.1), [(b_id.clone(), false), (a_id.clone(), false)]);

    let (s, v) = app.call(Method::DELETE, &format!("/v1/announcements/{a_id}"), None).await;
    assert_eq!((s, v), (StatusCode::OK, json!({"deleted": true})));
    assert_eq!(enabled(&app.get("/v1/announcements").await.1), [(b_id, false)]);
}
