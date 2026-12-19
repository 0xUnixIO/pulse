mod common;

use axum::http::{Method, StatusCode};
use common::TestApp;
use serde_json::json;

#[tokio::test]
async fn setup_login_logout_and_change_credentials() {
    let mut app = TestApp::new().await;
    assert_eq!(app.get("/healthz").await.1["status"], "ok");
    assert_eq!(app.get("/v1/auth/setup-status").await.1["needs_setup"], true);
    assert_eq!(app.get("/v1/auth/me").await.0, StatusCode::UNAUTHORIZED);

    app = app.admin().await;
    assert_eq!(app.get("/v1/auth/setup-status").await.1["needs_setup"], false);
    let (s, v) = app.call(Method::POST, "/v1/auth/setup", Some(json!({"username": "x", "password": "y"}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::FORBIDDEN, Some("admin already exists")));
    assert_eq!(app.get("/v1/auth/me").await.1["username"], "admin");

    // 密码错误
    let (s, v) = app.call(Method::POST, "/v1/auth/login", Some(json!({"username": "admin", "password": "nope"}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::UNAUTHORIZED, Some("invalid credentials")));

    // 当前密码填错：表单错误，不是登录失效，会话还在
    let (s, v) = app.call(Method::PUT, "/v1/auth/credentials", Some(json!({"old_password": "wrong", "new_password": "pw-new"}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid current password")));
    assert_eq!(app.get("/v1/auth/me").await.0, StatusCode::OK);

    // 改密码：旧会话全部失效，新密码能登录
    let (s, _) = app.call(Method::PUT, "/v1/auth/credentials", Some(json!({"old_password": "pw-123456", "new_password": "pw-new"}))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(app.get("/v1/auth/me").await.0, StatusCode::UNAUTHORIZED);
    let (s, v) = app.call(Method::POST, "/v1/auth/login", Some(json!({"username": "admin", "password": "pw-new"}))).await;
    assert_eq!(s, StatusCode::OK);
    app.token = Some(v["token"].as_str().unwrap().into());

    // 退出
    assert_eq!(app.call(Method::POST, "/v1/auth/logout", None).await.1["logged_out"], true);
    assert_eq!(app.get("/v1/auth/me").await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn unknown_api_paths_are_404_and_pages_fall_back_to_index() {
    let app = TestApp::new().await;
    let (s, _) = app.get("/v1/nope").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // 没有构建前端时页面路径返回 404 或 index.html，二者之一
    let (s, _) = app.raw(Method::GET, "/panel/users", None, "text/html").await;
    assert!(s == StatusCode::OK || s == StatusCode::NOT_FOUND);
}
