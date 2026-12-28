mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{Duration, Utc};
use common::TestApp;
use http_body_util::BodyExt;
use pulse_panel::domain::users::{NewUser, create};
use pulse_panel::model::User;
use serde_json::{Value, json};
use tower::ServiceExt;

/// 建一个普通用户，返回 (id, 订阅令牌)。
async fn user(app: &TestApp, name: &str) -> (String, String) {
    let u = create(&app.db.pool, NewUser { username: name.into(), ..Default::default() }).await.unwrap();
    let tok: String = sqlx::query_scalar("SELECT sub_token FROM users WHERE id = $1").bind(&u.id).fetch_one(&app.db.pool).await.unwrap();
    (u.id, tok)
}

async fn exec(app: &TestApp, sql: &str, binds: &[&str]) {
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.to_string()));
    for b in binds {
        q = q.bind(*b);
    }
    q.execute(&app.db.pool).await.unwrap();
}

async fn post(app: &TestApp, path: &str, body: Value) -> (StatusCode, Value) {
    app.call(Method::POST, path, Some(body)).await
}

/// 节点、入站、线路各一个，用户授权该入站。
async fn grant(app: &TestApp, uid: &str, node: &str, inbound: &str, host: &str, protocol: &str, method: &str) {
    exec(app, "INSERT INTO nodes (id, name) VALUES ($1, $1 || '-name') ON CONFLICT DO NOTHING", &[node]).await;
    exec(
        app,
        "INSERT INTO inbounds (id, node_id, protocol, tag, port, method) VALUES ($1, $2, $3, $1, 443, $4) ON CONFLICT DO NOTHING",
        &[inbound, node, protocol, method],
    )
    .await;
    exec(app, "INSERT INTO hosts (id, inbound_id, remark, address, region) VALUES ($1, $2, 'r', 'a.example.com', 'JP')", &[host, inbound]).await;
    exec(
        app,
        "INSERT INTO user_inbounds (id, user_id, inbound_id, created_at, group_id)
         VALUES ($1 || '-' || $2, $1, $2, '2026-01-01T00:00:00Z', '')",
        &[uid, inbound],
    )
    .await;
}

#[tokio::test]
async fn token_is_the_credential() {
    let app = TestApp::new().await;
    user(&app, "alice").await;
    let (s, v) = app.get("/v1/portal/nope/info").await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("invalid token")));
    for p in ["daily-usage", "node-usage", "hosts", "tickets"] {
        assert_eq!(app.get(&format!("/v1/portal/nope/{p}")).await.0, StatusCode::NOT_FOUND, "{p}");
    }
    assert_eq!(post(&app, "/v1/portal/nope/next-period", json!({})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(post(&app, "/v1/portal/nope/reset-token", json!({})).await.0, StatusCode::NOT_FOUND);
    // 旧路径已删除
    assert_ne!(app.call(Method::POST, "/api/me/reset-token?token=x", None).await.0, StatusCode::OK);
}

#[tokio::test]
async fn info_shows_account_plan_and_announcements() {
    let app = TestApp::new().await;
    let (uid, tok) = user(&app, "bob").await;
    let expire = pulse_panel::time::format(Utc::now() + Duration::days(40));
    exec(
        &app,
        "UPDATE users SET traffic_limit_bytes = 1000,
            expire_at = $2, current_plan_id = 'p1', data_limit_reset_strategy = 'month', created_at = '2026-01-31T08:00:00Z' WHERE id = $1",
        &[&uid, &expire],
    )
    .await;
    common::record_usage(&app.db.pool, &uid, (100, 200), (50, 100)).await;
    exec(&app, "INSERT INTO plans (id, name) VALUES ('p1', 'Pro')", &[]).await;

    // 没有公告时不带 announcements 字段
    let req = Request::get(format!("/v1/portal/{tok}/info")).header("host", "panel.local").header("x-forwarded-proto", "https").body(Body::empty()).unwrap();
    let resp = app.router.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v: Value = serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["username"], "bob");
    assert_eq!(v["status"], "active");
    assert_eq!(v["sub_url"], format!("https://panel.local/sub/{tok}"));
    assert_eq!((v["upload_bytes"].as_i64(), v["download_bytes"].as_i64(), v["total_bytes"].as_i64()), (Some(100), Some(200), Some(300)));
    assert_eq!(v["data_limit"], 1000);
    assert_eq!(v["expire_at"], expire);
    assert_eq!(v["next_traffic_reset_at"], "2026-03-03T08:00:00Z");
    assert_eq!(v["auto_traffic_reset"], false);
    assert_eq!(v["plan_name"], "Pro");
    assert!(v.get("announcements").is_none());

    // 激活的公告排最前
    exec(&app, "INSERT INTO announcements (id, title, content, enabled, created_at) VALUES ('a1', 'old', 'x', FALSE, now() - interval '1 day')", &[]).await;
    exec(&app, "INSERT INTO announcements (id, title, content, enabled, created_at) VALUES ('a2', 'on', 'y', TRUE, now() - interval '2 day')", &[]).await;
    exec(&app, "INSERT INTO announcements (id, title, content, enabled, created_at) VALUES ('a3', 'new', 'z', FALSE, now())", &[]).await;
    let v = app.get(&format!("/v1/portal/{tok}")).await.1;
    let ids: Vec<&str> = v["announcements"].as_array().unwrap().iter().map(|a| a["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["a2", "a3", "a1"]);
    assert_eq!(v["announcements"][0]["enabled"], true);

    // 停用的用户看到的是实际状态；没有到期时间时为 null
    exec(&app, "UPDATE users SET status = 'disabled', expire_at = NULL, data_limit_reset_strategy = 'no_reset' WHERE id = $1", &[&uid]).await;
    let v = app.get(&format!("/v1/portal/{tok}/info")).await.1;
    assert_eq!(v["status"], "disabled");
    assert!(v["expire_at"].is_null() && v["next_traffic_reset_at"].is_null());
}

#[tokio::test]
async fn daily_and_node_usage() {
    let app = TestApp::new().await;
    let (uid, tok) = user(&app, "carol").await;
    exec(&app, "INSERT INTO nodes (id, name) VALUES ('n1', 'Tokyo')", &[]).await;
    let today = pulse_panel::time::day(Utc::now());
    // 实测计费（12 月 19 日）之前的旧数据
    let old = "2026-12-01".to_string();
    for (node, date, up, down) in
        [("n1", &today, "10", "20"), ("gone", &today, "1", "2"), ("gone2", &old, "3", "4"), ("n1", &old, "100", "200"), ("idle", &today, "0", "0")]
    {
        exec(
            &app,
            "INSERT INTO usage_daily (user_id, node_id, date, kind, billed_up, billed_down, up_bytes, down_bytes)
             VALUES ($1, $2, $3, 'user', $4::int8, $5::int8, $4::int8 * 2, $5::int8 * 2)",
            &[&uid, node, date, up, down],
        )
        .await;
    }
    let v = app.get(&format!("/v1/portal/{tok}/daily-usage")).await.1;
    assert_eq!(v["daily"], json!([{"date": today, "upload_bytes": 11, "download_bytes": 22, "raw_upload_bytes": 22, "raw_download_bytes": 44}]));

    let v = app.get(&format!("/v1/portal/{tok}/node-usage")).await.1;
    let usage = v["usage"].as_array().unwrap();
    // 每台服务器的计费和实测；已删除的合成一行，不显示节点 id；12 月 19 日之前的旧数据没有实测，不显示
    assert_eq!(
        usage,
        &vec![
            json!({ "node_id": "n1", "node_name": "Tokyo", "total_bytes": 30, "measured_bytes": 60 }),
            json!({ "node_id": "", "node_name": "已删除的服务器", "total_bytes": 3, "measured_bytes": 6 }),
        ],
        "{v}"
    );

    // 只看某一天
    let yesterday = pulse_panel::time::day(Utc::now() - Duration::days(1));
    exec(
        &app,
        "INSERT INTO usage_daily (user_id, node_id, date, kind, billed_up, billed_down, up_bytes, down_bytes) VALUES ($1, 'n1', $2, 'user', 5, 6, 7, 8)",
        &[&uid, &yesterday],
    )
    .await;
    let v = app.get(&format!("/v1/portal/{tok}/node-usage?date={yesterday}")).await.1;
    assert_eq!(v["usage"], json!([{ "node_id": "n1", "node_name": "Tokyo", "total_bytes": 11, "measured_bytes": 15 }]));
    let v = app.get(&format!("/v1/portal/{tok}/node-usage?date={today}")).await.1;
    assert_eq!(v["usage"][0]["total_bytes"], 30, "不含昨天的: {v}");
    assert_eq!(app.get(&format!("/v1/portal/{tok}/node-usage")).await.1["usage"][0]["total_bytes"], 41, "整个周期");
    assert_eq!(app.get(&format!("/v1/portal/{tok}/node-usage?date=2099-01-01")).await.1["usage"], json!([]));

    let (_, other) = user(&app, "dave").await;
    assert_eq!(app.get(&format!("/v1/portal/{other}/daily-usage")).await.1["daily"], json!([]));
    assert_eq!(app.get(&format!("/v1/portal/{other}/node-usage")).await.1["usage"], json!([]));
}

#[tokio::test]
async fn hosts_and_exclusions() {
    let app = TestApp::new().await;
    let (uid, tok) = user(&app, "erin").await;
    grant(&app, &uid, "n1", "ib1", "h1", "anytls", "").await;
    grant(&app, &uid, "n2", "ib2", "h2", "shadowsocks", "2022-blake3-aes-128-gcm").await;
    exec(&app, "UPDATE nodes SET disabled = true WHERE id = 'n2'", &[]).await;

    let v = app.get(&format!("/v1/portal/{tok}/hosts")).await.1;
    let hosts = v["hosts"].as_array().unwrap();
    assert_eq!(hosts.len(), 1, "停用节点的线路不显示: {v}");
    assert_eq!(hosts[0]["host_id"], "h1");
    assert_eq!(hosts[0]["protocol"], "anytls");
    assert_eq!(hosts[0]["node_name"], "n1-name");
    assert_eq!(hosts[0]["region"], "JP");
    assert_eq!(hosts[0]["excluded"], false);
    assert_eq!(hosts[0]["traffic_rate"], 1.0);
    exec(&app, "UPDATE inbounds SET traffic_rate = 0.5 WHERE id = 'ib1'", &[]).await;
    assert_eq!(app.get(&format!("/v1/portal/{tok}/hosts")).await.1["hosts"][0]["traffic_rate"], 0.5);

    let path = format!("/v1/portal/{tok}/hosts/exclude");
    let (s, v) = post(&app, &path, json!({"excluded": true})).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("host_id is required")));
    let (s, v) = post(&app, &path, json!({"host_id": "nope", "excluded": true})).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("host not found")));
    let (s, v) = app.raw(Method::POST, &path, Some(b"{".to_vec()), "application/json").await;
    assert_eq!((s, String::from_utf8_lossy(&v).contains("invalid json")), (StatusCode::BAD_REQUEST, true));

    let mut changes = app.state.subscribe_changes();
    changes.mark_unchanged();
    for _ in 0..2 {
        assert_eq!(post(&app, &path, json!({"host_id": "h1", "excluded": true})).await.1["ok"], true);
    }
    assert_eq!(app.get(&format!("/v1/portal/{tok}/hosts")).await.1["hosts"][0]["excluded"], true);
    // 只影响订阅，不通知节点
    assert!(!changes.has_changed().unwrap());

    assert_eq!(post(&app, &path, json!({"host_id": "h1", "excluded": false})).await.1["ok"], true);
    assert_eq!(app.get(&format!("/v1/portal/{tok}/hosts")).await.1["hosts"][0]["excluded"], false);
}

/// 排一期 100 字节、30 天的。
async fn queue(app: &TestApp, uid: &str) {
    exec(app, "INSERT INTO user_periods (user_id, traffic_bytes, days) VALUES ($1, 100, 30)", &[uid]).await;
}

#[tokio::test]
async fn self_service_next_period() {
    let app = TestApp::new().await;
    let (uid, tok) = user(&app, "frank").await;
    let path = format!("/v1/portal/{tok}/next-period");
    let expire = pulse_panel::time::format(Utc::now() + Duration::days(50));
    exec(&app, "UPDATE users SET traffic_limit_bytes = 100, expire_at = $2 WHERE id = $1", &[&uid, &expire]).await;
    queue(&app, &uid).await;
    let refused = |want: &'static str| {
        let (app, path) = (&app, &path);
        async move {
            let (s, v) = post(app, path, json!({})).await;
            assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some(want)));
        }
    };

    let v = app.get(&format!("/v1/portal/{tok}/info")).await.1;
    assert_eq!((v["queued_periods"].as_i64(), v["queued_bytes"].as_i64()), (Some(1), Some(100)));
    let end = pulse_panel::time::parse(v["period_end"].as_str().unwrap()).unwrap();
    assert!((end - Utc::now() - Duration::days(20)).num_seconds().abs() <= 2, "{end}");
    refused("本期流量还没用完，用完后才能提前开始下一期").await;

    common::record_usage(&app.db.pool, &uid, (60, 60), (60, 60)).await;
    let mut changes = app.state.subscribe_changes();
    changes.mark_unchanged();
    let (s, v) = post(&app, &path, json!({})).await;
    assert_eq!((s, v["ok"].as_bool()), (StatusCode::OK, Some(true)), "{v}");
    assert!(changes.has_changed().unwrap());
    let u = User::get(&app.db.pool, &uid).await.unwrap().unwrap();
    assert_eq!((u.traffic_limit, u.used_bytes, u.queued_periods), (100, 0, 0));
    assert!((u.expire_at.unwrap() - Utc::now() - Duration::days(30)).num_seconds().abs() <= 2);
    assert_eq!(app.get(&format!("/v1/portal/{tok}/node-usage")).await.1["usage"], json!([]));

    common::record_usage(&app.db.pool, &uid, (60, 60), (60, 60)).await;
    refused("没有待开始的下一期，请续费").await;
    exec(&app, "UPDATE users SET expire_at = '2026-01-01T00:00:00Z' WHERE id = $1", &[&uid]).await;
    refused("账户已到期，请续费").await;
    exec(&app, "UPDATE users SET status = 'disabled' WHERE id = $1", &[&uid]).await;
    refused("账户已停用，不能开始下一期").await;
}

#[tokio::test]
async fn auto_traffic_reset_toggle() {
    let app = TestApp::new().await;
    let (uid, tok) = user(&app, "gina").await;
    let path = format!("/v1/portal/{tok}/auto-traffic-reset");
    let (s, v) = post(&app, &path, json!({})).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("enabled is required")));
    let (s, _) = app.raw(Method::POST, &path, Some(b"nope".to_vec()), "application/json").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // 未超流量：只改开关
    let v = post(&app, &path, json!({"enabled": true})).await.1;
    assert_eq!(v, json!({"ok": true, "auto_traffic_reset": true, "started": false}));
    assert!(User::get(&app.db.pool, &uid).await.unwrap().unwrap().auto_traffic_reset);

    // 已用完流量、有排队的期：打开时立即开始并通知节点
    let expire = pulse_panel::time::format(Utc::now() + Duration::days(90));
    exec(&app, "UPDATE users SET auto_traffic_reset = FALSE, traffic_limit_bytes = 1000, expire_at = $2 WHERE id = $1", &[&uid, &expire]).await;
    queue(&app, &uid).await;
    common::record_usage(&app.db.pool, &uid, (600, 600), (600, 600)).await;
    let mut changes = app.state.subscribe_changes();
    changes.mark_unchanged();
    let v = post(&app, &path, json!({"enabled": true})).await.1;
    assert_eq!(v, json!({"ok": true, "auto_traffic_reset": true, "started": true}));
    assert!(changes.has_changed().unwrap());
    assert_eq!(User::get(&app.db.pool, &uid).await.unwrap().unwrap().used_bytes, 0);

    let v = post(&app, &path, json!({"enabled": false})).await.1;
    assert_eq!(v, json!({"ok": true, "auto_traffic_reset": false, "started": false}));
    assert!(!User::get(&app.db.pool, &uid).await.unwrap().unwrap().auto_traffic_reset);
}

#[tokio::test]
async fn reset_token_rotates_link_and_credentials() {
    let app = TestApp::new().await;
    let (uid, tok) = user(&app, "hank").await;
    grant(&app, &uid, "n1", "ib1", "h1", "anytls", "").await;
    grant(&app, &uid, "n1", "ib2", "h2", "shadowsocks", "2022-blake3-aes-128-gcm").await;
    let before = User::get(&app.db.pool, &uid).await.unwrap().unwrap();

    let mut changes = app.state.subscribe_changes();
    changes.mark_unchanged();
    let (s, v) = app.call(Method::POST, &format!("/v1/portal/{tok}/reset-token"), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let new = v["token"].as_str().unwrap().to_string();
    assert_eq!(new.len(), 32);
    assert_ne!(new, tok);
    assert!(v["sub_url"].as_str().unwrap().ends_with(&format!("/sub/{new}")));
    assert!(changes.has_changed().unwrap());

    let after = User::get(&app.db.pool, &uid).await.unwrap().unwrap();
    assert_eq!(after.sub_token, new);
    // 代理密码换了：AnyTLS 直接用它，SS 的用户密钥由它派生
    assert_ne!(after.secret, before.secret);
    assert_eq!(after.secret.len(), 32);

    // 旧令牌立即失效
    assert_eq!(app.get(&format!("/v1/portal/{tok}/info")).await.0, StatusCode::NOT_FOUND);
    assert_eq!(app.get(&format!("/v1/portal/{new}/info")).await.0, StatusCode::OK);
    let (s, v) = app.call(Method::POST, &format!("/v1/portal/{tok}/reset-token"), None).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("invalid token")));
}

#[tokio::test]
async fn password_login_returns_sub_token() {
    let app = TestApp::new().await.admin().await;
    let (uid, tok) = user(&app, "portal-ivy").await;
    let hash = bcrypt::hash("secret-pw", 4).unwrap();
    exec(&app, "UPDATE users SET password = $2 WHERE id = $1", &[&uid, &hash]).await;

    let login = |u: &str, p: &str| post(&app, "/v1/user/login", json!({"username": u, "password": p}));
    let (s, v) = login("portal-ivy", "secret-pw").await;
    assert_eq!((s, v["sub_token"].as_str()), (StatusCode::OK, Some(tok.as_str())));
    let (s, v) = login("  portal-ivy ", "secret-pw").await;
    assert_eq!((s, v["sub_token"].as_str()), (StatusCode::OK, Some(tok.as_str())));

    let (s, v) = login("", "x").await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("username and password are required")));
    let (s, v) = login("portal-ivy", &"x".repeat(73)).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("password too long")));
    let (s, v) = app.raw(Method::POST, "/v1/user/login", Some(b"{".to_vec()), "application/json").await;
    assert_eq!((s, String::from_utf8_lossy(&v).contains("invalid json")), (StatusCode::BAD_REQUEST, true));
    let (s, v) = login("nobody-here", "x").await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::UNAUTHORIZED, Some("invalid credentials")));
    // 管理员不能从用户登录入口登录
    let (s, _) = login("admin", "pw-123456").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // 没设密码
    user(&app, "portal-nopw").await;
    let (s, v) = login("portal-nopw", "x").await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::UNAUTHORIZED, Some("password not set, please contact admin")));

    // 同一账号失败 10 次后锁定，正确密码也不行；别的账号不受影响
    for _ in 0..10 {
        assert_eq!(login("portal-ivy", "wrong").await.0, StatusCode::UNAUTHORIZED);
    }
    let (s, v) = login("PORTAL-IVY", "secret-pw").await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::TOO_MANY_REQUESTS, Some("too many failed attempts, try again later")));
}

#[tokio::test]
async fn portal_tickets() {
    let app = TestApp::new().await.admin().await;
    let (_, tok) = user(&app, "jack").await;
    let (_, other) = user(&app, "kate").await;
    let base = format!("/v1/portal/{tok}/tickets");

    assert_eq!(app.get(&base).await.1, json!({"tickets": []}));
    let (s, v) = post(&app, &base, json!({"title": "help", "content": "  "})).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("title and content are required")));
    let (s, t) = post(&app, &base, json!({"title": "help", "content": "it broke"})).await;
    assert_eq!(s, StatusCode::OK, "{t}");
    assert_eq!((t["status"].as_str(), t["username"].as_str(), t["title"].as_str()), (Some("open"), Some("jack"), Some("help")));
    let id = t["id"].as_str().unwrap().to_string();

    let list = app.get(&base).await.1;
    assert_eq!(list["tickets"][0]["id"], id.as_str());
    let d = app.get(&format!("{base}/{id}")).await.1;
    assert_eq!(d["ticket"]["id"], id.as_str());
    assert_eq!(d["messages"][0]["content"], "it broke");
    assert_eq!(d["messages"][0]["is_admin"], false);
    assert_eq!(d["images"], json!([]));

    // 别人看不到、回复不了
    let foreign = format!("/v1/portal/{other}/tickets/{id}");
    let (s, v) = app.get(&foreign).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("ticket not found")));
    assert_eq!(post(&app, &format!("{foreign}/reply"), json!({"content": "x"})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(app.get(&format!("/v1/portal/{other}/tickets")).await.1, json!({"tickets": []}));

    // 管理员回复后状态 replied，用户再回复变回 open
    assert_eq!(post(&app, &format!("/v1/tickets/{id}/reply"), json!({"content": "try again"})).await.0, StatusCode::OK);
    assert_eq!(app.get(&base).await.1["tickets"][0]["status"], "replied");
    let (s, m) = post(&app, &format!("{base}/{id}/reply"), json!({"content": "still broken"})).await;
    assert_eq!((s, m["is_admin"].as_bool(), m["ticket_id"].as_str()), (StatusCode::OK, Some(false), Some(id.as_str())));
    assert_eq!(app.get(&base).await.1["tickets"][0]["status"], "open");
    let (s, v) = post(&app, &format!("{base}/{id}/reply"), json!({"content": ""})).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("content is required")));

    // 关闭后用户不能回复
    assert_eq!(post(&app, &format!("/v1/tickets/{id}/close"), json!({})).await.0, StatusCode::OK);
    let (s, v) = post(&app, &format!("{base}/{id}/reply"), json!({"content": "hello?"})).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("ticket is closed")));
    assert_eq!(app.get(&format!("{base}/{id}")).await.1["messages"].as_array().unwrap().len(), 3);
}
