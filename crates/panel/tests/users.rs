//! 管理后台的用户接口和按周期重置流量的任务。

mod common;

use axum::http::{Method, StatusCode};
use chrono::{Duration, Utc};
use common::TestApp;
use pulse_panel::model::{User, UserInbound};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::watch;

async fn seed_inbounds(p: &PgPool) {
    sqlx::raw_sql(
        "INSERT INTO nodes (id, name, address) VALUES ('n1', 'Tokyo', '1.2.3.4'), ('n2', 'Osaka', '');
         INSERT INTO inbounds (id, node_id, protocol, tag, port, method) VALUES
            ('ss', 'n1', 'shadowsocks', 'ss-1', 1001, '2022-blake3-aes-128-gcm'),
            ('at', 'n1', 'anytls', 'at-1', 1002, ''),
            ('at2', 'n2', 'anytls', 'at-2', 1003, '');",
    )
    .execute(p)
    .await
    .unwrap();
}

/// 自上次检查以来是否通知过节点重新下发配置。
fn changed(rx: &mut watch::Receiver<u64>) -> bool {
    let c = rx.has_changed().unwrap();
    rx.borrow_and_update();
    c
}

async fn create(app: &TestApp, body: Value) -> Value {
    let (s, v) = app.call(Method::POST, "/v1/users", Some(body)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v
}

async fn accesses(p: &PgPool, uid: &str) -> Vec<UserInbound> {
    UserInbound::by_user(p, uid).await.unwrap()
}

#[tokio::test]
async fn endpoints_require_admin() {
    let app = TestApp::new().await;
    for (m, path) in [(Method::GET, "/v1/users"), (Method::POST, "/v1/users"), (Method::PUT, "/v1/users/x"), (Method::DELETE, "/v1/users/x")] {
        let (s, _) = app.call(m, path, Some(json!({}))).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{path}");
    }
}

#[tokio::test]
async fn create_list_and_get() {
    let app = TestApp::new().await.admin().await;
    let p = &app.db.pool;
    seed_inbounds(p).await;
    let mut rx = app.state.subscribe_changes();

    let v = create(
        &app,
        json!({
            "username": "  alice ", "traffic_limit_bytes": 1000, "expire_at": "2027-01-15T00:00:00.000Z",
            "data_limit_reset_strategy": "month", "note": " hi ", "inbound_ids": ["ss", "at", "missing", "at"],
            "password": "portal-pw"
        }),
    )
    .await;
    let id = v["id"].as_str().unwrap().to_string();
    assert_eq!(v["username"], "alice");
    assert_eq!(v["status"], "active");
    assert_eq!(v["note"], "hi");
    assert_eq!(v["expire_at"], "2027-01-15T00:00:00Z");
    assert_eq!((v["traffic_limit_bytes"].as_i64(), v["plan_traffic_limit_bytes"].as_i64()), (Some(1000), Some(1000)));
    assert_eq!(v["data_limit_reset_strategy"], "month");
    assert_eq!(v["sub_token"].as_str().unwrap().len(), 32);
    assert!(v["created_at"].as_str().unwrap().starts_with("20"));
    assert!(changed(&mut rx));

    // 自助页密码存的是 bcrypt 哈希
    let hash: String = sqlx::query_scalar("SELECT password FROM users WHERE id = $1").bind(&id).fetch_one(p).await.unwrap();
    assert!(bcrypt::verify("portal-pw", &hash).unwrap());

    // 不存在的入站忽略，重复的只建一条
    let acc = accesses(p, &id).await;
    assert_eq!(acc.len(), 2);
    assert!(acc.iter().all(|a| a.group_id.is_empty()));
    let (s, v) = app.get(&format!("/v1/users/{id}/inbounds")).await;
    assert_eq!((s, v["total"].as_i64()), (StatusCode::OK, Some(2)));
    assert_eq!(v["inbounds"][0]["group_id"], "");

    // 没选入站时不用通知节点
    create(&app, json!({"username": "bob"})).await;
    assert!(!changed(&mut rx));
    sqlx::query("UPDATE users SET status = 'disabled' WHERE username = 'bob'").execute(p).await.unwrap();

    let (s, v) = app.call(Method::POST, "/v1/users", Some(json!({"username": "alice"}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::CONFLICT, Some("username already exists")));
    let (s, v) = app.call(Method::POST, "/v1/users", Some(json!({"username": "  "}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("username is required")));
    let (s, v) = app.call(Method::POST, "/v1/users", Some(json!({"username": "c", "data_limit_reset_strategy": "hourly"}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid data_limit_reset_strategy")));
    let (s, v) = app.call(Method::POST, "/v1/users", Some(json!({"username": "c", "password": "x".repeat(73)}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("password too long")));
    let (s, _) = app.call(Method::POST, "/v1/users", Some(json!({"username": "c", "expire_at": "soon"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(User::select(p, "username = $1", &["c"]).await.unwrap().is_empty());

    // 列表：不含管理员，带实际状态，可按状态和用户名筛
    let (_, v) = app.get("/v1/users").await;
    assert_eq!(v["total"], 2);
    assert_eq!(v["users"].as_array().unwrap().len(), 2);
    assert!(v["users"].as_array().unwrap().iter().all(|u| u["is_admin"] == false));
    let (_, v) = app.get("/v1/users?search=ALI").await;
    assert_eq!((v["total"].as_i64(), v["users"][0]["username"].as_str()), (Some(1), Some("alice")));
    assert_eq!(v["users"][0]["effective_status"], "active");
    let (_, v) = app.get("/v1/users?status=disabled").await;
    assert_eq!((v["total"].as_i64(), v["users"][0]["username"].as_str()), (Some(1), Some("bob")));
    assert_eq!(v["users"][0]["status"], "disabled");

    let (s, v) = app.get(&format!("/v1/users/{id}")).await;
    assert_eq!((s, v["username"].as_str()), (StatusCode::OK, Some("alice")));
    assert_eq!(v["effective_status"], "active");
    let (s, v) = app.get("/v1/users/nope").await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("user not found")));
}

#[tokio::test]
async fn update_changes_only_given_fields() {
    let app = TestApp::new().await.admin().await;
    let p = &app.db.pool;
    seed_inbounds(p).await;
    let v = create(&app, json!({"username": "alice", "traffic_limit_bytes": 1000, "expire_at": "2027-01-15T00:00:00Z", "inbound_ids": ["ss", "at"]})).await;
    let id = v["id"].as_str().unwrap().to_string();
    let ss_before = accesses(p, &id).await.into_iter().find(|a| a.inbound_id == "ss").unwrap();
    // 用量入账写的计数、组授权、自助页会话
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "UPDATE users SET connections = 3 WHERE id = '{id}';
         INSERT INTO usage_daily (user_id, node_id, date, kind, billed_up, billed_down) VALUES ('{id}', 'n1', '2026-12-18', 'user', 7, 8);
         INSERT INTO user_inbounds (id, user_id, inbound_id, created_at, group_id)
            VALUES ('g-at2', '{id}', 'at2', '2026-01-01T00:00:00Z', 'g1');
         INSERT INTO portal_sessions (token, user_id, expires_at) VALUES ('sess', '{id}', now() + interval '1 day');"
    )))
    .execute(p)
    .await
    .unwrap();
    let mut rx = app.state.subscribe_changes();
    let path = format!("/v1/users/{id}");

    // 与前端编辑框发的一样
    let (s, v) = app
        .call(
            Method::PUT,
            &path,
            Some(json!({
                "status": "disabled", "data_limit_reset_strategy": "week", "note": "  vip ", "inbound_ids": ["ss"],
                "traffic_limit_bytes": 2000, "expire_at": null, "last_traffic_reset_at": "2026-12-01T00:00:00.000Z", "password": "new-pw"
            })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["status"].as_str(), v["effective_status"].as_str()), (Some("disabled"), Some("disabled")));
    assert!(v.get("expire_at").is_none(), "null 表示改为永久");
    assert_eq!((v["traffic_limit_bytes"].as_i64(), v["plan_traffic_limit_bytes"].as_i64()), (Some(2000), Some(2000)));
    assert_eq!((v["note"].as_str(), v["data_limit_reset_strategy"].as_str()), (Some("vip"), Some("week")));
    assert_eq!(v["last_traffic_reset_at"], "2026-12-01T00:00:00Z");
    assert_eq!((v["upload_bytes"].as_i64(), v["download_bytes"].as_i64(), v["connections"].as_i64()), (Some(7), Some(8), Some(3)));
    assert!(changed(&mut rx));
    // inbound_ids 只管单独授权：保留的记录不变，没选的删掉，组授权不受影响
    let acc = accesses(p, &id).await;
    let mut ibs: Vec<&str> = acc.iter().map(|a| a.inbound_id.as_str()).collect();
    ibs.sort();
    assert_eq!(ibs, ["at2", "ss"]);
    assert_eq!(acc.iter().find(|a| a.inbound_id == "ss").unwrap(), &ss_before);
    assert_eq!(acc.iter().find(|a| a.inbound_id == "at2").unwrap().id, "g-at2");
    let sessions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM portal_sessions").fetch_one(p).await.unwrap();
    assert_eq!(sessions, 0);
    let hash: String = sqlx::query_scalar("SELECT password FROM users WHERE id = $1").bind(&id).fetch_one(p).await.unwrap();
    assert!(bcrypt::verify("new-pw", &hash).unwrap());

    // 限额不变时单独改套餐基础额度；清除上次重置时间；空密码清除
    let (s, v) = app
        .call(
            Method::PUT,
            &path,
            Some(json!({"traffic_limit_bytes": 2000, "plan_traffic_limit_bytes": 500, "clear_last_traffic_reset_at": true, "password": ""})),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!((v["traffic_limit_bytes"].as_i64(), v["plan_traffic_limit_bytes"].as_i64()), (Some(2000), Some(500)));
    assert!(v.get("last_traffic_reset_at").is_none());
    assert_eq!((v["status"].as_str(), v["note"].as_str()), (Some("disabled"), Some("vip")), "没给的字段不变");
    let hash: String = sqlx::query_scalar("SELECT password FROM users WHERE id = $1").bind(&id).fetch_one(p).await.unwrap();
    assert_eq!(hash, "");
    // 只改备注不通知节点
    rx.borrow_and_update();
    app.call(Method::PUT, &path, Some(json!({"note": "x"}))).await;
    assert!(!changed(&mut rx));
    // 不给 inbound_ids 时授权不动
    assert_eq!(accesses(p, &id).await.len(), 2);
    // 空列表删掉全部单独授权，组授权还在
    app.call(Method::PUT, &path, Some(json!({"inbound_ids": []}))).await;
    assert_eq!(accesses(p, &id).await.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["g-at2"]);

    // 校验失败时什么都不改
    for (body, err) in [
        (json!({"status": "on_hold"}), "invalid status"),
        (json!({"data_limit_reset_strategy": "x"}), "invalid data_limit_reset_strategy"),
        (json!({"note": "changed", "password": "p".repeat(73)}), "password too long"),
    ] {
        let (s, v) = app.call(Method::PUT, &path, Some(body)).await;
        assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some(err)));
    }
    assert_eq!(User::get(p, &id).await.unwrap().unwrap().note, "x");
    // 超流量、到期是算出来的：编辑框原样回传时照常保存，库里的状态不变
    let stored = User::get(p, &id).await.unwrap().unwrap().status;
    for st in ["limited", "expired"] {
        let (s, _) = app.call(Method::PUT, &path, Some(json!({"status": st, "note": st}))).await;
        assert_eq!(s, StatusCode::OK);
        let u = User::get(p, &id).await.unwrap().unwrap();
        assert_eq!((u.status.as_str(), u.note.as_str()), (stored.as_str(), st));
    }
    app.call(Method::PUT, &path, Some(json!({"note": "x"}))).await;
    let (s, v) = app.call(Method::PUT, "/v1/users/nope", Some(json!({"note": "x"}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("user not found")));
    let (s, v) = app.call(Method::PUT, &path, Some(json!({"expire_at": "never"}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid json")));
}

#[tokio::test]
async fn groups_and_direct_grants_in_one_request() {
    let app = TestApp::new().await.admin().await;
    let p = &app.db.pool;
    seed_inbounds(p).await;
    sqlx::raw_sql("INSERT INTO user_groups (id, name, inbound_ids) VALUES ('g1', 'basic', 'ss,at'), ('g2', 'osaka', 'at2')").execute(p).await.unwrap();
    let mut rx = app.state.subscribe_changes();
    let grants = |id: String| async move {
        let mut v: Vec<(String, String)> = accesses(p, &id).await.into_iter().map(|a| (a.inbound_id, a.group_id)).collect();
        v.sort();
        v
    };
    let pair = |i: &str, g: &str| (i.to_string(), g.to_string());

    // 新建时一起加入用户组；同一条线路可同时有单独授权和组授权；不存在的组跳过
    let v = create(&app, json!({"username": "alice", "group_ids": ["g1", "nope"], "inbound_ids": ["at"]})).await;
    let id = v["id"].as_str().unwrap().to_string();
    assert_eq!(v["effective_status"], "active");
    assert!(changed(&mut rx));
    assert_eq!(grants(id.clone()).await, [pair("at", ""), pair("at", "g1"), pair("ss", "g1")]);
    let (_, v) = app.get("/v1/user-groups/g1/members").await;
    assert_eq!(v["members"][0]["user_id"], id.as_str());

    // 换组：退出 g1 收回它的授权，加入 g2；单独授权不动
    let path = format!("/v1/users/{id}");
    let (s, v) = app.call(Method::PUT, &path, Some(json!({"group_ids": ["g2"]}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(changed(&mut rx));
    assert_eq!(grants(id.clone()).await, [pair("at", ""), pair("at2", "g2")]);
    let members: Vec<String> = sqlx::query_scalar("SELECT group_id FROM user_group_members WHERE user_id = $1").bind(&id).fetch_all(p).await.unwrap();
    assert_eq!(members, ["g2"]);

    // 同样的组再发一次：没有改动，不通知节点
    app.call(Method::PUT, &path, Some(json!({"group_ids": ["g2"]}))).await;
    assert!(!changed(&mut rx));
    // 空列表退出全部组
    app.call(Method::PUT, &path, Some(json!({"group_ids": []}))).await;
    assert_eq!(grants(id.clone()).await, [pair("at", "")]);
}

#[tokio::test]
async fn enabling_auto_start_starts_next_period_at_once() {
    let app = TestApp::new().await.admin().await;
    let p = &app.db.pool;
    let expire = Utc::now() + Duration::days(90);
    let v = create(&app, json!({"username": "alice", "traffic_limit_bytes": 100, "expire_at": pulse_panel::time::format(expire)})).await;
    let id = v["id"].as_str().unwrap().to_string();
    sqlx::query("INSERT INTO user_periods (user_id, traffic_bytes, days) VALUES ($1, 100, 30)").bind(&id).execute(p).await.unwrap();
    common::record_usage(p, &id, (60, 60), (60, 60)).await;
    let mut rx = app.state.subscribe_changes();

    let (s, v) = app.call(Method::PUT, &format!("/v1/users/{id}"), Some(json!({"auto_traffic_reset": true}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["auto_traffic_reset"], true);
    assert_eq!(v["used_bytes"], 0);
    let new_expire = pulse_panel::time::parse(v["expire_at"].as_str().unwrap()).unwrap();
    assert!((Utc::now() + Duration::days(30) - new_expire).num_seconds().abs() <= 2);
    assert!(changed(&mut rx));

    // 关掉开关只是落库
    let (_, v) = app.call(Method::PUT, &format!("/v1/users/{id}"), Some(json!({"auto_traffic_reset": false}))).await;
    assert_eq!(v["auto_traffic_reset"], false);
    assert!(!changed(&mut rx));
}

#[tokio::test]
async fn delete_removes_dependent_rows() {
    let app = TestApp::new().await.admin().await;
    let p = &app.db.pool;
    seed_inbounds(p).await;
    sqlx::raw_sql(
        "INSERT INTO user_groups (id, name) VALUES ('g1', 'vip'); INSERT INTO hosts (id, inbound_id, address, port) VALUES ('h1', 'ss', 'a.example', 1001);",
    )
    .execute(p)
    .await
    .unwrap();
    let id = create(&app, json!({"username": "alice", "inbound_ids": ["ss"]})).await["id"].as_str().unwrap().to_string();
    let other = create(&app, json!({"username": "bob", "inbound_ids": ["ss"]})).await["id"].as_str().unwrap().to_string();
    for uid in [&id, &other] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO sub_access_logs (user_id, ip, user_agent, accessed_at) VALUES ('{uid}', '1.1.1.1', 'ua', '2026-12-18T00:00:00Z');
             INSERT INTO usage_daily (user_id, node_id, date, kind, billed_up, billed_down) VALUES ('{uid}', 'n1', '2026-12-18', 'user', 1, 1);
             INSERT INTO user_group_members (group_id, user_id) VALUES ('g1', '{uid}');
             INSERT INTO user_host_exclusions (user_id, host_id) VALUES ('{uid}', 'h1');
             INSERT INTO portal_sessions (token, user_id, expires_at) VALUES ('t-{uid}', '{uid}', now());
             INSERT INTO orders (id, user_id) VALUES ('o-{uid}', '{uid}');"
        )))
        .execute(p)
        .await
        .unwrap();
    }
    let mut rx = app.state.subscribe_changes();

    let (s, v) = app.call(Method::DELETE, &format!("/v1/users/{id}"), None).await;
    assert_eq!((s, v["deleted"].as_bool()), (StatusCode::OK, Some(true)));
    assert!(changed(&mut rx));
    for table in ["user_inbounds", "sub_access_logs", "usage_daily", "user_group_members", "user_host_exclusions", "portal_sessions", "orders"] {
        let sql = format!("SELECT COUNT(*) FROM {table} WHERE user_id = $1");
        let mine: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.clone())).bind(&id).fetch_one(p).await.unwrap();
        let others: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).bind(&other).fetch_one(p).await.unwrap();
        // 订单是账目，保留
        assert_eq!((mine, others), (if table == "orders" { 1 } else { 0 }, 1), "{table}");
    }
    assert!(User::get(p, &id).await.unwrap().is_none());

    let (s, v) = app.call(Method::DELETE, &format!("/v1/users/{id}"), None).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("user not found")));
    // 管理员这一行不能删，否则初始化接口会重新开放
    let admin_id: String = sqlx::query_scalar("SELECT id FROM users WHERE is_admin").fetch_one(p).await.unwrap();
    let (s, v) = app.call(Method::DELETE, &format!("/v1/users/{admin_id}"), None).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("cannot delete admin user")));
}

#[tokio::test]
async fn reset_traffic_token_and_credentials() {
    let app = TestApp::new().await.admin().await;
    let p = &app.db.pool;
    let v = create(&app, json!({"username": "alice"})).await;
    let id = v["id"].as_str().unwrap().to_string();
    let old_token = v["sub_token"].as_str().unwrap().to_string();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO usage_daily (user_id, node_id, date, kind, billed_up, billed_down, up_bytes, down_bytes) VALUES ('{id}', 'n1', '2026-12-18', 'user', 5, 6, 4, 4);"
    )))
    .execute(p)
    .await
    .unwrap();
    let mut rx = app.state.subscribe_changes();

    let (s, v) = app.call(Method::POST, &format!("/v1/users/{id}/reset-traffic"), Some(json!({}))).await;
    assert_eq!((s, v["ok"].as_bool()), (StatusCode::OK, Some(true)));
    let u = User::get(p, &id).await.unwrap().unwrap();
    assert_eq!((u.upload_bytes, u.download_bytes, u.used_bytes, u.raw_upload_bytes), (0, 0, 0, 0));
    assert!(u.last_traffic_reset_at.is_some_and(|t| (Utc::now() - t).num_seconds() < 10));
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM usage_daily").fetch_one(p).await.unwrap();
    assert_eq!(rows, 0);
    assert!(changed(&mut rx));
    let (s, v) = app.call(Method::POST, "/v1/users/nope/reset-traffic", Some(json!({}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("user not found")));

    let (s, v) = app.call(Method::POST, &format!("/v1/users/{id}/regenerate-sub-token"), Some(json!({}))).await;
    assert_eq!(s, StatusCode::OK);
    let token = v["sub_token"].as_str().unwrap();
    assert_eq!(token.len(), 32);
    assert_ne!(token, old_token);
    assert_eq!(User::get(p, &id).await.unwrap().unwrap().sub_token, token);
    let (s, _) = app.call(Method::POST, "/v1/users/nope/regenerate-sub-token", Some(json!({}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // 留空随机生成
    let cred_path = format!("/v1/users/{id}/credentials");
    let (s, v) = app.call(Method::PUT, &cred_path, Some(json!({}))).await;
    assert_eq!(s, StatusCode::OK);
    let u = User::get(p, &id).await.unwrap().unwrap();
    assert_eq!((v["secret"].as_str(), u.secret.len()), (Some(u.secret.as_str()), 32));
    assert!(changed(&mut rx));
    let (_, v) = app.call(Method::PUT, &cred_path, Some(json!({"secret": " s3 "}))).await;
    assert_eq!(v, json!({"secret": "s3"}));
    let (s, _) = app.call(Method::PUT, "/v1/users/nope/credentials", Some(json!({}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn sub_logs_and_node_usage() {
    let app = TestApp::new().await.admin().await;
    let p = &app.db.pool;
    seed_inbounds(p).await;
    let id = create(&app, json!({"username": "alice"})).await["id"].as_str().unwrap().to_string();
    for i in 0..60 {
        sqlx::query("INSERT INTO sub_access_logs (user_id, ip, user_agent, accessed_at) VALUES ($1, $2, 'clash', $3)")
            .bind(&id)
            .bind(format!("10.0.0.{i}"))
            .bind(format!("2026-12-18T00:00:{:02}Z", i % 60))
            .execute(p)
            .await
            .unwrap();
    }
    let (s, v) = app.get(&format!("/v1/users/{id}/sub-logs?limit=50")).await;
    assert_eq!(s, StatusCode::OK);
    let logs = v["logs"].as_array().unwrap();
    assert_eq!(logs.len(), 50);
    assert_eq!((logs[0]["ip"].as_str(), logs[0]["accessed_at"].as_str()), (Some("10.0.0.59"), Some("2026-12-18T00:00:59Z")));
    assert_eq!(logs[0]["user_id"], id.as_str());
    assert!(logs[0]["id"].is_i64());
    assert_eq!(app.get(&format!("/v1/users/{id}/sub-logs?limit=5")).await.1["logs"].as_array().unwrap().len(), 5);
    assert_eq!(app.get(&format!("/v1/users/{id}/sub-logs?limit=999")).await.1["logs"].as_array().unwrap().len(), 50);
    assert_eq!(app.get("/v1/users/nope/sub-logs").await.1["logs"], json!([]));

    sqlx::query(
        "INSERT INTO usage_daily (user_id, node_id, date, kind, inbound, billed_up, billed_down, up_bytes, down_bytes) VALUES
            ($1, 'n1', '2026-12-17', 'legacy', '', 10, 20, 5, 10), ($1, 'n1', '2026-12-18', 'user', 'ss-1', 1, 0, 1, 0),
            ($1, 'n1', '2026-12-18', 'relay', 'anytls-2', 0, 1, 0, 1),
            ($1, 'gone', '2026-12-18', 'user', '', 100, 0, 50, 0), ($1, 'n2', '2026-12-18', 'user', '', 0, 0, 0, 0)",
    )
    .bind(&id)
    .execute(p)
    .await
    .unwrap();
    let (s, v) = app.get(&format!("/v1/users/{id}/node-usage")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        v["usage"],
        json!([
            {"node_id": "gone", "node_name": "gone", "upload_bytes": 100, "download_bytes": 0, "total_bytes": 100,
             "raw_upload_bytes": 50, "raw_download_bytes": 0, "raw_total_bytes": 50},
            {"node_id": "n1", "node_name": "Tokyo", "upload_bytes": 11, "download_bytes": 21, "total_bytes": 32,
             "raw_upload_bytes": 6, "raw_download_bytes": 11, "raw_total_bytes": 17},
        ])
    );
}

#[tokio::test]
async fn periodic_traffic_reset_job() {
    let app = TestApp::new().await;
    let p = &app.db.pool;
    let now = Utc::now();
    let fmt = pulse_panel::time::format;
    // due：按天、25 小时前注册、续费叠加过限额；fresh：按天、23 小时前重置过；never：不重置
    for (id, strategy, created, last) in [
        ("due", "day", fmt(now - Duration::hours(25)), None),
        ("fresh", "day", fmt(now - Duration::days(30)), Some(fmt(now - Duration::hours(23)))),
        ("never", "no_reset", fmt(now - Duration::days(400)), None),
        ("noplan", "month", "2026-01-31T00:00:00Z".to_string(), Some("2026-10-31T00:00:00Z".to_string())),
    ] {
        sqlx::query(
            "INSERT INTO users (id, username, status, data_limit_reset_strategy, traffic_limit_bytes, plan_traffic_limit_bytes, created_at, last_traffic_reset_at, secret, password)
             VALUES ($1, $1, 'active', $2, 300, $3, $4, $5, '', '')",
        )
        .bind(id)
        .bind(strategy)
        .bind(if id == "noplan" { 0i64 } else { 100 })
        .bind(created)
        .bind(last)
        .execute(p)
        .await
        .unwrap();
        sqlx::query("INSERT INTO usage_daily (user_id, node_id, date, kind, billed_up, billed_down) VALUES ($1, 'n1', '2026-12-18', 'user', 200, 200)")
            .bind(id)
            .execute(p)
            .await
            .unwrap();
    }
    let mut rx = app.state.subscribe_changes();

    let n = pulse_panel::jobs::users::reset_due(&app.state, now).await.unwrap();
    assert_eq!(n, 2);
    assert!(changed(&mut rx));
    let due = User::get(p, "due").await.unwrap().unwrap();
    assert_eq!((due.used_bytes, due.upload_bytes, due.traffic_limit, due.plan_traffic_limit), (0, 0, 100, 100));
    assert_eq!(due.last_traffic_reset_at.map(fmt), Some(fmt(now)));
    assert_eq!(due.effective_status_at(now), "active");
    // 没有套餐基础额度时限额不动；10 月 31 日起一个月是 12 月 1 日（Go AddDate），已到期
    let noplan = User::get(p, "noplan").await.unwrap().unwrap();
    assert_eq!((noplan.used_bytes, noplan.traffic_limit), (0, 300));
    for id in ["fresh", "never"] {
        let u = User::get(p, id).await.unwrap().unwrap();
        assert_eq!((u.used_bytes, u.traffic_limit), (400, 300), "{id}");
    }
    let left: Vec<String> = sqlx::query_scalar("SELECT user_id FROM usage_daily ORDER BY user_id").fetch_all(p).await.unwrap();
    assert_eq!(left, ["fresh", "never"]);

    // 刚重置过，下一轮不再重置
    assert_eq!(pulse_panel::jobs::users::reset_due(&app.state, now + Duration::minutes(1)).await.unwrap(), 0);
    assert!(!changed(&mut rx));
}

#[tokio::test]
async fn period_job_starts_due_and_missed_once() {
    let app = TestApp::new().await;
    let p = &app.db.pool;
    let now = Utc::now();
    // (用户, 自动开始, 剩余天数, 已用, 排队期数)，额度和每期都是 100、30 天
    for (id, auto, days, used, queued) in [
        ("missed", true, 50, 150, 1),
        ("off", false, 50, 150, 1),
        ("due", false, 30, 40, 1),
        ("due-limited", true, 30, 150, 1),
        ("none", true, 90, 150, 0),
        ("unused", true, 50, 50, 1),
    ] {
        sqlx::query("INSERT INTO users (id, username, status, traffic_limit_bytes, auto_traffic_reset, expire_at, created_at) VALUES ($1, $1, 'active', 100, $2, $3, $4)")
            .bind(id)
            .bind(auto)
            .bind(pulse_panel::time::format(now + Duration::days(days)))
            .bind(pulse_panel::time::format(now))
            .execute(p)
            .await
            .unwrap();
        sqlx::query("INSERT INTO user_periods (user_id, traffic_bytes, days) SELECT $1, 100, 30 FROM generate_series(1, $2)")
            .bind(id)
            .bind(queued)
            .execute(p)
            .await
            .unwrap();
        common::record_usage(p, id, (used, 0), (used, 0)).await;
    }
    let mut rx = app.state.subscribe_changes();

    // 几处同时触发也只开始一次
    let run = || pulse_panel::jobs::users::start_periods(&app.state, now);
    let (a, b, c) = tokio::join!(run(), run(), run());
    assert_eq!(a.unwrap() + b.unwrap() + c.unwrap(), 3);
    assert!(changed(&mut rx));
    // (额度, 已用, 排队, 剩余天数)：满期的带上剩余流量
    for (id, want) in [
        ("missed", (100, 0, 0, 30)),
        ("off", (100, 150, 1, 50)),
        ("due", (160, 0, 0, 30)),
        ("due-limited", (100, 0, 0, 30)),
        ("none", (100, 150, 0, 90)),
        ("unused", (100, 50, 1, 50)),
    ] {
        let u = User::get(p, id).await.unwrap().unwrap();
        let days = ((u.expire_at.unwrap() - now).num_seconds() as f64 / 86400.0).round() as i64;
        assert_eq!((u.traffic_limit, u.used_bytes, u.queued_periods, days), want, "{id}");
    }
    assert_eq!(run().await.unwrap(), 0);
    assert!(!changed(&mut rx));
}
