//! 用户组接口：增删改、成员、同步授权、套用套餐。

mod common;

use axum::http::{Method, StatusCode};
use common::TestApp;
use pulse_panel::model::UserInbound;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::watch;

async fn seed(p: &PgPool) {
    sqlx::raw_sql(
        "INSERT INTO nodes (id, name, disabled) VALUES ('n1', 'Tokyo', false), ('n2', 'Osaka', false);
         INSERT INTO inbounds (id, node_id, protocol, tag, port, method) VALUES
            ('ss', 'n1', 'shadowsocks', 'ss-1', 1001, '2022-blake3-aes-256-gcm'),
            ('at', 'n1', 'anytls', 'at-1', 1002, ''),
            ('at2', 'n2', 'anytls', 'at-2', 1003, '');
         INSERT INTO users (id, username, status, created_at, secret, password) VALUES
            ('u1', 'alice', 'active', '2026-01-01T00:00:00Z', '', ''),
            ('u2', 'bob', 'disabled', '2026-01-01T00:00:00Z', '', '');
         -- alice 已有 ss 的直接授权，加入组后再建一条组授权
         INSERT INTO user_inbounds (id, user_id, inbound_id, created_at, group_id)
            VALUES ('direct', 'u1', 'ss', '2026-01-01T00:00:00Z', '');",
    )
    .execute(p)
    .await
    .unwrap();
}

fn changed(rx: &mut watch::Receiver<u64>) -> bool {
    let c = rx.has_changed().unwrap();
    rx.borrow_and_update();
    c
}

async fn group_accesses(p: &PgPool, gid: &str) -> Vec<UserInbound> {
    UserInbound::select(p, "group_id = $1 ORDER BY user_id, inbound_id", &[gid]).await.unwrap()
}

async fn new_group(app: &TestApp, body: Value) -> String {
    let (s, v) = app.call(Method::POST, "/v1/user-groups", Some(body)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    v["id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn crud_and_members() {
    let mut app = TestApp::new().await.admin().await;
    let token = app.token.take();
    assert_eq!(app.get("/v1/user-groups").await.0, StatusCode::UNAUTHORIZED);
    app.token = token;
    let p = &app.db.pool;
    seed(p).await;

    let (s, v) = app.call(Method::POST, "/v1/user-groups", Some(json!({"name": " ", "inbound_ids": ""}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("name is required")));
    let gid = new_group(&app, json!({"name": " VIP ", "remark": "r", "inbound_ids": "ss, at,,ss"})).await;
    let (_, v) = app.get("/v1/user-groups").await;
    assert_eq!(v["user_groups"], json!([{"id": gid, "name": "VIP", "remark": "r", "inbound_ids": "ss,at,ss", "member_count": 0, "member_ids": []}]));

    // 加成员：同步组授权，组里重复的入站只建一条
    let mut rx = app.state.subscribe_changes();
    let members_path = format!("/v1/user-groups/{gid}/members");
    let (s, v) = app.call(Method::POST, &members_path, Some(json!({"user_id": "u1"}))).await;
    assert_eq!((s, v["added"].as_bool()), (StatusCode::CREATED, Some(true)));
    assert!(changed(&mut rx));
    let acc = group_accesses(p, &gid).await;
    assert_eq!(acc.iter().map(|a| a.inbound_id.as_str()).collect::<Vec<_>>(), ["at", "ss"]);
    assert_eq!(app.call(Method::POST, &members_path, Some(json!({"user_id": "u2"}))).await.0, StatusCode::CREATED);
    // 重复加入不出错
    assert_eq!(app.call(Method::POST, &members_path, Some(json!({"user_id": "u2"}))).await.0, StatusCode::CREATED);

    let (s, v) = app.call(Method::POST, &members_path, Some(json!({"user_id": "ghost"}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("user not found")));
    let (s, v) = app.call(Method::POST, &members_path, Some(json!({}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("user_id is required")));
    let (s, v) = app.call(Method::POST, "/v1/user-groups/nope/members", Some(json!({"user_id": "u1"}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("user group not found")));

    let (s, v) = app.get(&members_path).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["members"], json!([{"user_id": "u1", "username": "alice"}, {"user_id": "u2", "username": "bob"}]));
    assert_eq!(app.get("/v1/user-groups/nope/members").await.0, StatusCode::NOT_FOUND);
    let (_, v) = app.get("/v1/user-groups").await;
    assert_eq!((v["user_groups"][0]["member_count"].as_i64(), &v["user_groups"][0]["member_ids"]), (Some(2), &json!(["u1", "u2"])));

    // 改组的入站：所有成员的组授权跟着重建，原记录 id 尽量不变
    let at_id = group_accesses(p, &gid).await.into_iter().find(|a| a.user_id == "u1" && a.inbound_id == "at").unwrap().id;
    rx.borrow_and_update();
    let (s, v) =
        app.call(Method::PUT, &format!("/v1/user-groups/{gid}"), Some(json!({"name": "VIP2", "remark": "", "inbound_ids": "at,at2", "member_count": 2}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v, json!({"id": gid, "name": "VIP2", "remark": "", "inbound_ids": "at,at2"}));
    assert!(changed(&mut rx));
    let acc = group_accesses(p, &gid).await;
    let pairs: Vec<(&str, &str)> = acc.iter().map(|a| (a.user_id.as_str(), a.inbound_id.as_str())).collect();
    assert_eq!(pairs, [("u1", "at"), ("u1", "at2"), ("u2", "at"), ("u2", "at2")]);
    assert_eq!(acc[0].id, at_id);
    assert_eq!(UserInbound::by_user(p, "u1").await.unwrap().iter().filter(|a| a.id == "direct").count(), 1, "直接授权不受影响");
    let (s, v) = app.call(Method::PUT, "/v1/user-groups/nope", Some(json!({"name": "x"}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("user group not found")));
    let (s, _) = app.call(Method::PUT, &format!("/v1/user-groups/{gid}"), Some(json!({"name": ""}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // 同步：返回成员数和涉及的节点
    let (s, v) = app.call(Method::POST, &format!("/v1/user-groups/{gid}/sync"), Some(json!({}))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!((v["synced_members"].as_i64(), &v["affected_nodes"]), (Some(2), &json!(["n1", "n2"])));
    assert_eq!(app.call(Method::POST, "/v1/user-groups/nope/sync", Some(json!({}))).await.0, StatusCode::NOT_FOUND);

    // 移出成员：删掉他来自该组的授权
    rx.borrow_and_update();
    let (s, v) = app.call(Method::DELETE, &format!("{members_path}/u2"), None).await;
    assert_eq!((s, v["removed"].as_bool()), (StatusCode::OK, Some(true)));
    assert!(changed(&mut rx));
    assert!(group_accesses(p, &gid).await.iter().all(|a| a.user_id == "u1"));
    assert_eq!(app.get(&members_path).await.1["members"].as_array().unwrap().len(), 1);

    // 删组：成员关系和组授权一起删
    let (s, v) = app.call(Method::DELETE, &format!("/v1/user-groups/{gid}"), None).await;
    assert_eq!((s, v["deleted"].as_bool()), (StatusCode::OK, Some(true)));
    assert!(changed(&mut rx));
    assert!(group_accesses(p, &gid).await.is_empty());
    let members: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_group_members").fetch_one(p).await.unwrap();
    assert_eq!(members, 0);
    assert_eq!(UserInbound::by_user(p, "u1").await.unwrap().len(), 1);
    let (s, v) = app.call(Method::DELETE, &format!("/v1/user-groups/{gid}"), None).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("user group not found")));
}
