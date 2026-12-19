mod common;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use common::TestApp;
use http_body_util::BodyExt;
use pulse_panel::domain::users::{NewUser, create};
use serde_json::{Value, json};
use tower::ServiceExt;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR-fake-image-body";
const BOUNDARY: &str = "XyZpulseBoundary";

fn multipart(field: &str, filename: &str, data: &[u8]) -> Vec<u8> {
    let mut b =
        format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{field}\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n")
            .into_bytes();
    b.extend_from_slice(data);
    b.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    b
}

async fn upload(app: &TestApp, path: &str, field: &str, filename: &str, data: &[u8]) -> (StatusCode, Value) {
    let ct = format!("multipart/form-data; boundary={BOUNDARY}");
    let (s, body) = app.raw(Method::POST, path, Some(multipart(field, filename, data)), &ct).await;
    (s, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

/// 不带登录令牌的 GET。
async fn anon_get(app: &TestApp, path: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    let req = Request::get(path).body(Body::empty()).unwrap();
    let resp = app.router.clone().oneshot(req).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    (status, headers, resp.into_body().collect().await.unwrap().to_bytes().to_vec())
}

/// 用户建一个工单，返回 (用户的订阅令牌, 工单 id)。
async fn ticket(app: &TestApp) -> (String, String) {
    let u = create(&app.db.pool, NewUser { username: format!("u{}", pulse_panel::ids::next()), ..Default::default() }).await.unwrap();
    let tok: String = sqlx::query_scalar("SELECT sub_token FROM users WHERE id = $1").bind(&u.id).fetch_one(&app.db.pool).await.unwrap();
    let (s, t) = app.call(Method::POST, &format!("/v1/portal/{tok}/tickets"), Some(json!({"title": "t", "content": "c"}))).await;
    assert_eq!(s, StatusCode::OK, "{t}");
    (tok, t["id"].as_str().unwrap().to_string())
}

#[tokio::test]
async fn admin_endpoints_require_login() {
    let app = TestApp::new().await;
    for (m, p) in [
        (Method::GET, "/v1/tickets"),
        (Method::GET, "/v1/tickets/x"),
        (Method::POST, "/v1/tickets/x/reply"),
        (Method::POST, "/v1/tickets/x/close"),
        (Method::POST, "/v1/tickets/x/reopen"),
        (Method::POST, "/v1/tickets/x/images"),
    ] {
        assert_eq!(app.call(m, p, Some(json!({}))).await.0, StatusCode::UNAUTHORIZED, "{p}");
    }
}

#[tokio::test]
async fn admin_handles_tickets() {
    let app = TestApp::new().await.admin().await;
    assert_eq!(app.get("/v1/tickets").await.1, json!({"tickets": []}));
    let (_, a) = ticket(&app).await;
    let (_, b) = ticket(&app).await;

    // 最近更新的在前
    let ids = |v: Value| v["tickets"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(ids(app.get("/v1/tickets").await.1), [b.clone(), a.clone()]);

    let (s, v) = app.get("/v1/tickets/nope").await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("not found")));
    let (s, v) = app.call(Method::POST, "/v1/tickets/nope/reply", Some(json!({"content": "x"}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("not found")));
    let (s, v) = app.raw(Method::POST, &format!("/v1/tickets/{a}/reply"), Some(b"{".to_vec()), "application/json").await;
    assert_eq!((s, String::from_utf8_lossy(&v).contains("invalid json")), (StatusCode::BAD_REQUEST, true));

    let (s, m) = app.call(Method::POST, &format!("/v1/tickets/{a}/reply"), Some(json!({"content": "on it"}))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!((m["is_admin"].as_bool(), m["content"].as_str(), m["ticket_id"].as_str()), (Some(true), Some("on it"), Some(a.as_str())));
    assert!(m["id"].as_str().is_some_and(|s| !s.is_empty()) && m["created_at"].is_string());

    let d = app.get(&format!("/v1/tickets/{a}")).await.1;
    assert_eq!(d["ticket"]["status"], "replied");
    let contents: Vec<&str> = d["messages"].as_array().unwrap().iter().map(|m| m["content"].as_str().unwrap()).collect();
    assert_eq!(contents, ["c", "on it"]);
    // 回复会把工单顶到最前
    assert_eq!(ids(app.get("/v1/tickets").await.1)[0], a);

    assert_eq!(app.call(Method::POST, &format!("/v1/tickets/{a}/close"), Some(json!({}))).await.1, json!({"ok": true}));
    assert_eq!(app.get(&format!("/v1/tickets/{a}")).await.1["ticket"]["status"], "closed");
    // 已关闭的工单要先重新打开才能回复
    let (s, v) = app.call(Method::POST, &format!("/v1/tickets/{a}/reply"), Some(json!({"content": "late"}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("ticket is closed")));
    assert_eq!(app.get(&format!("/v1/tickets/{a}")).await.1["ticket"]["status"], "closed");
    assert_eq!(app.call(Method::POST, &format!("/v1/tickets/{a}/reopen"), Some(json!({}))).await.1, json!({"ok": true}));
    assert_eq!(app.get(&format!("/v1/tickets/{a}")).await.1["ticket"]["status"], "open");
    assert_eq!(app.call(Method::POST, "/v1/tickets/nope/close", Some(json!({}))).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn image_upload_and_serving() {
    let app = TestApp::new().await.admin().await;
    let (tok, id) = ticket(&app).await;

    // 管理员上传
    let (s, img) = upload(&app, &format!("/v1/tickets/{id}/images"), "file", "dir/shot.PNG", PNG).await;
    assert_eq!(s, StatusCode::OK, "{img}");
    assert_eq!(img["filename"], "shot.PNG");
    assert_eq!(img["size"], PNG.len());
    assert_eq!(img["ticket_id"], id.as_str());
    let stored = img["stored_name"].as_str().unwrap().to_string();
    assert!(stored.ends_with(".png") && stored.len() == 36, "{stored}");
    assert!(app.state.config.data_dir.join("uploads/tickets").join(&stored).exists());

    // 公开访问，不用登录
    let (s, headers, body) = anon_get(&app, &format!("/v1/uploads/tickets/{stored}")).await;
    assert_eq!((s, body.as_slice()), (StatusCode::OK, PNG));
    assert_eq!(headers["content-type"], "image/png");
    assert_eq!(headers["x-content-type-options"], "nosniff");

    // 路径穿越、目录外的文件、不存在的文件都是 404
    std::fs::write(app.state.config.data_dir.join("secret.png"), b"x").unwrap();
    for p in ["..%2Fsecret.png", "..%2F..%2Fetc%2Fpasswd", "%2E%2E%2Fsecret.png", "x.svg", "missing.png", "a%5Cb.png"] {
        assert_eq!(anon_get(&app, &format!("/v1/uploads/tickets/{p}")).await.0, StatusCode::NOT_FOUND, "{p}");
    }

    // 用户在自助页上传，出现在详情里
    let (s, img2) = upload(&app, &format!("/v1/portal/{tok}/tickets/{id}/images"), "file", "a.jpg", &[0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3]).await;
    assert_eq!(s, StatusCode::OK, "{img2}");
    assert!(img2["stored_name"].as_str().unwrap().ends_with(".jpg"));
    let d = app.get(&format!("/v1/tickets/{id}")).await.1;
    assert_eq!(d["images"].as_array().unwrap().len(), 2);
    // 别人的工单传不了
    let (other, _) = ticket(&app).await;
    let (s, v) = upload(&app, &format!("/v1/portal/{other}/tickets/{id}/images"), "file", "a.png", PNG).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("ticket not found")));
}

#[tokio::test]
async fn image_upload_validation() {
    let app = TestApp::new().await.admin().await;
    let (_, id) = ticket(&app).await;
    let path = format!("/v1/tickets/{id}/images");
    let err = |v: &Value| v["error"].as_str().map(String::from);

    let (s, v) = upload(&app, "/v1/tickets/nope/images", "file", "a.png", PNG).await;
    assert_eq!((s, err(&v).as_deref()), (StatusCode::NOT_FOUND, Some("ticket not found")));
    let (s, v) = upload(&app, &path, "other", "a.png", PNG).await;
    assert_eq!((s, err(&v).as_deref()), (StatusCode::BAD_REQUEST, Some("missing file")));
    let (s, v) = upload(&app, &path, "file", "a.html", PNG).await;
    assert_eq!((s, err(&v).as_deref()), (StatusCode::BAD_REQUEST, Some("unsupported file type")));
    // 扩展名是图片、内容不是
    let (s, v) = upload(&app, &path, "file", "a.png", b"<html><script>alert(1)</script>").await;
    assert_eq!((s, err(&v).as_deref()), (StatusCode::BAD_REQUEST, Some("unsupported file type")));
    // 不是 multipart
    let (s, v) = app.call(Method::POST, &path, Some(json!({}))).await;
    assert_eq!((s, err(&v).as_deref()), (StatusCode::BAD_REQUEST, Some("file too large (max 5MB)")));
    // 超过 5MB
    let mut big = PNG.to_vec();
    big.resize((5 << 20) + 1, 0);
    let (s, v) = upload(&app, &path, "file", "a.png", &big).await;
    assert_eq!((s, err(&v).as_deref()), (StatusCode::BAD_REQUEST, Some("file too large (max 5MB)")));
    // 正好 5MB 可以
    big.truncate(5 << 20);
    assert_eq!(upload(&app, &path, "file", "a.png", &big).await.0, StatusCode::OK);

    // 每个工单最多 20 张
    for _ in 1..20 {
        assert_eq!(upload(&app, &path, "file", "a.png", PNG).await.0, StatusCode::OK);
    }
    let (s, v) = upload(&app, &path, "file", "a.png", PNG).await;
    assert_eq!((s, err(&v).as_deref()), (StatusCode::BAD_REQUEST, Some("too many images (max 20)")));
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ticket_images").fetch_one(&app.db.pool).await.unwrap();
    assert_eq!(n, 20);
    let files = std::fs::read_dir(app.state.config.data_dir.join("uploads/tickets")).unwrap().count();
    assert_eq!(files, 20, "被拒的上传不留文件");
}
