//! 节点接口：增删改查、删除时的连带清理、安装令牌和清理任务。

mod common;

use axum::http::{Method, StatusCode};
use common::TestApp;
use serde_json::{Value, json};

async fn create_node(app: &TestApp, body: Value) -> String {
    let (s, v) = app.call(Method::POST, "/v1/nodes", Some(body)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v["id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn node_crud_keeps_fields_the_form_does_not_send() {
    let app = TestApp::new().await;
    assert_eq!(app.get("/v1/nodes").await.0, StatusCode::UNAUTHORIZED);
    let app = app.admin().await;
    let mut changes = app.state.subscribe_changes();

    let (s, v) = app.call(Method::POST, "/v1/nodes", Some(json!({"name": "  "}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("name is required")));
    let (s, v) = app.call(Method::POST, "/v1/nodes", Some(json!({"name": 1}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid json")));

    // 新建：前端只给名称等；公网地址等节点连上面板时自动填
    let (s, v) = app
        .call(
            Method::POST,
            "/v1/nodes",
            Some(json!({"name": "JP-1", "expire_at": null, "panel_url": "https://vps.example", "remark": "r", "disabled": false, "panel_domain": "p.example", "https_port": 8443})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let id = v["id"].as_str().unwrap().to_string();
    assert_eq!(id.len(), 18);
    assert_eq!((v["address"].as_str(), v["https_port"].as_i64()), (Some(""), Some(8443)));
    assert_eq!(v["expire_at"], Value::Null);
    // 没填价格：金额为空，币种和周期取默认
    assert_eq!((v["price_cents"].clone(), v["price_currency"].as_str(), v["price_period_months"].as_i64()), (Value::Null, Some("USD"), Some(1)));
    assert!(changes.has_changed().unwrap());
    changes.mark_unchanged();

    let (s, v) = app.get("/v1/nodes").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["nodes"][0]["id"], id.as_str());
    assert_eq!(v["nodes"][0]["online"], false);
    assert_eq!(app.get(&format!("/v1/nodes/{id}")).await.1["online"], false);
    let (s, v) = app.get("/v1/nodes/nope").await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("node not found")));

    // 编辑表单不带 panel_domain / https_port，不能被清掉
    let edit = json!({"name": "JP-1b", "address": " 9.9.9.9 ", "expire_at": "2027-01-15", "panel_url": "", "remark": "r2", "disabled": true});
    let (s, v) = app.call(Method::PUT, &format!("/v1/nodes/{id}"), Some(edit)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["address"], "9.9.9.9");
    assert_eq!(v["expire_at"], "2027-01-15T00:00:00Z");
    assert_eq!((v["panel_domain"].as_str(), v["https_port"].as_i64()), (Some("p.example"), Some(8443)));
    assert_eq!(v["disabled"].as_bool(), Some(true));
    assert!(changes.has_changed().unwrap());
    let stored: (Option<String>, bool) = sqlx::query_as("SELECT expire_at, disabled FROM nodes WHERE id = $1").bind(&id).fetch_one(&app.db.pool).await.unwrap();
    assert_eq!(stored, (Some("2027-01-15T00:00:00Z".into()), true));

    // null 清除到期时间；没传的字段不变
    let (_, v) = app.call(Method::PUT, &format!("/v1/nodes/{id}"), Some(json!({"expire_at": null}))).await;
    assert_eq!((v["expire_at"].clone(), v["name"].as_str()), (Value::Null, Some("JP-1b")));

    // 价格：币种转大写；只改别的字段时价格保持；null 清除金额
    let (s, v) = app.call(Method::PUT, &format!("/v1/nodes/{id}"), Some(json!({"price_cents": 895, "price_currency": "eur", "price_period_months": 12}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["price_cents"].as_i64(), v["price_currency"].as_str(), v["price_period_months"].as_i64()), (Some(895), Some("EUR"), Some(12)));
    let (_, v) = app.call(Method::PUT, &format!("/v1/nodes/{id}"), Some(json!({"remark": "r3"}))).await;
    assert_eq!((v["price_cents"].as_i64(), v["price_currency"].as_str(), v["price_period_months"].as_i64()), (Some(895), Some("EUR"), Some(12)));
    let (_, v) = app.call(Method::PUT, &format!("/v1/nodes/{id}"), Some(json!({"price_cents": null}))).await;
    assert_eq!((v["price_cents"].clone(), v["price_currency"].as_str()), (Value::Null, Some("EUR")));

    for (body, msg) in [
        (json!({"https_port": 70000}), "https_port must be between 0 and 65535"),
        (json!({"expire_at": "soon"}), "invalid expire_at"),
        (json!({"address": "https://9.9.9.9:8081/"}), "address must be a host name or IP, without scheme, port or path"),
        (json!({"name": ""}), "name is required"),
        (json!({"price_cents": -1}), "price_cents must be between 0 and 100000000"),
        (json!({"price_currency": "dollar"}), "price_currency must be a 3-letter currency code"),
        (json!({"price_period_months": 0}), "price_period_months must be between 1 and 120"),
    ] {
        let (s, v) = app.call(Method::PUT, &format!("/v1/nodes/{id}"), Some(body)).await;
        assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some(msg)));
    }
    let (s, v) = app.call(Method::PUT, "/v1/nodes/nope", Some(json!({"name": "x"}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("node not found")));
}

#[tokio::test]
async fn deleting_a_node_cleans_up_dependents() {
    let app = TestApp::new().await.admin().await;
    let n1 = create_node(&app, json!({"name": "landing", "address": "1.1.1.1"})).await;
    let n2 = create_node(&app, json!({"name": "relay"})).await;
    let p = &app.db.pool;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO users (id, username, status, created_at, secret, password, is_admin) VALUES ('u1', 'alice', 'active', '2026-01-01T00:00:00Z', 'ss', '', FALSE);
         INSERT INTO inbounds (id, node_id, protocol, tag, port, method, password) VALUES
            ('i1', '{n1}', 'shadowsocks', 'ss-1', 8388, '2022-blake3-aes-128-gcm', 'AAAAAAAAAAAAAAAAAAAAAA=='),
            ('i2', '{n2}', 'anytls', 'at-1', 0, '', '');
         UPDATE inbounds SET relay_to = '{n1}' WHERE id = 'i2';
         INSERT INTO user_inbounds (id, user_id, inbound_id, created_at) VALUES ('a1', 'u1', 'i1', '2026-01-01T00:00:00Z'),
            ('a2', 'u1', 'i2', '2026-01-01T00:00:00Z');
         INSERT INTO hosts (id, inbound_id, address, port) VALUES ('h1', 'i1', 'a.example', 8388), ('h2', 'i2', 'b.example', 443);
         INSERT INTO usage_daily (date, node_id, user_id, kind, billed_up) VALUES ('2026-12-18', '{n1}', 'u1', 'user', 9);
         INSERT INTO user_host_exclusions (user_id, host_id) VALUES ('u1', 'h1'), ('u1', 'h2');
         INSERT INTO user_groups (id, name, inbound_ids) VALUES ('g1', 'vip', 'i2, i1');
         INSERT INTO cf_domains (id, cf_token, zone_id, zone_name) VALUES ('cf1', 't', 'z', 'example.com');
         INSERT INTO node_domains (id, node_id, cf_domain_id, fqdn) VALUES ('d1', '{n1}', 'cf1', 'a.example.com');
         INSERT INTO enroll_tokens (token, node_id, expires_at) VALUES ('tok', '{n1}', NOW());"
    )))
    .execute(p)
    .await
    .unwrap();

    // 另一个节点的入站还在用它中转，先拒绝
    let (s, v) = app.call(Method::DELETE, &format!("/v1/nodes/{n1}"), None).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert!(v["error"].as_str().unwrap().contains("at-1"));
    sqlx::query("UPDATE inbounds SET relay_to = NULL WHERE id = 'i2'").execute(p).await.unwrap();

    let changes = app.state.subscribe_changes();
    let (s, v) = app.call(Method::DELETE, &format!("/v1/nodes/{n1}"), None).await;
    assert_eq!((s, v["deleted"].as_bool()), (StatusCode::OK, Some(true)));
    assert!(changes.has_changed().unwrap());

    let count = |sql: &'static str| async move { sqlx::query_scalar::<_, i64>(sql).fetch_one(p).await.unwrap() };
    assert_eq!(count("SELECT COUNT(*) FROM inbounds").await, 1);
    assert_eq!(count("SELECT COUNT(*) FROM hosts").await, 1);
    assert_eq!(count("SELECT COUNT(*) FROM user_inbounds").await, 1, "只剩另一个节点上的授权");
    assert_eq!(count("SELECT COUNT(*) FROM user_host_exclusions").await, 1);
    assert_eq!(count("SELECT COUNT(*) FROM enroll_tokens").await, 0);
    assert_eq!(count("SELECT COUNT(*) FROM usage_daily").await, 1, "账本保留，用户的已用流量不变");
    let group: String = sqlx::query_scalar("SELECT inbound_ids FROM user_groups WHERE id = 'g1'").fetch_one(p).await.unwrap();
    assert_eq!(group, "i2");
    let nd: Option<String> = sqlx::query_scalar("SELECT node_id FROM node_domains WHERE id = 'd1'").fetch_one(p).await.unwrap();
    assert_eq!(nd, None, "域名记录还在，只是不再分给这个节点");

    let (s, v) = app.call(Method::DELETE, &format!("/v1/nodes/{n1}"), None).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("node not found")));
}

#[tokio::test]
async fn enroll_token_and_cleanup_job() {
    let app = TestApp::new().await.admin().await;
    let id = create_node(&app, json!({"name": "n"})).await;

    let (s, v) = app.call(Method::POST, "/v1/nodes/nope/enroll-token", Some(json!({}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("node not found")));
    let (s, v) = app.raw(Method::POST, &format!("/v1/nodes/{id}/enroll-token"), Some(b"{x".to_vec()), "application/json").await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{}", String::from_utf8_lossy(&v));

    // 空请求体用默认 1 小时
    let (s, bytes) = app.raw(Method::POST, &format!("/v1/nodes/{id}/enroll-token?server=https://panel.example.com/"), None, "application/json").await;
    assert_eq!(s, StatusCode::OK);
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    let token = v["token"].as_str().unwrap();
    assert_eq!(token.len(), 64);
    assert_eq!(v["server_url"], "https://panel.example.com");
    assert_eq!(
        v["install_command"].as_str().unwrap(),
        format!(
            "bash <(curl -fsSL https://raw.githubusercontent.com/0xUnixIO/pulse/main/scripts/install.sh) node --server=https://panel.example.com --node-id={id} --token={token}"
        )
    );
    assert_eq!(v["manual_command"].as_str().unwrap(), format!("pulse-node enroll --server=https://panel.example.com --node-id={id} --token={token}"));
    let expires = pulse_panel::time::parse(v["expires_at"].as_str().unwrap()).unwrap();
    let left = (expires - chrono::Utc::now()).num_seconds();
    assert!((3590..=3600).contains(&left), "{left}");
    let (node_id, secs): (String, f64) = sqlx::query_as("SELECT node_id, EXTRACT(EPOCH FROM expires_at - NOW())::float8 FROM enroll_tokens WHERE token = $1")
        .bind(token)
        .fetch_one(&app.db.pool)
        .await
        .unwrap();
    assert_eq!(node_id, id);
    assert!(secs > 3500.0);

    // 有效期最多 24 小时
    let (_, v) = app.call(Method::POST, &format!("/v1/nodes/{id}/enroll-token"), Some(json!({"ttl_seconds": 999_999}))).await;
    let expires = pulse_panel::time::parse(v["expires_at"].as_str().unwrap()).unwrap();
    assert!((expires - chrono::Utc::now()).num_seconds() <= 86_400);

    // 清理：只删过期满一天的
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO enroll_tokens (token, node_id, expires_at) VALUES ('old', '{id}', NOW() - INTERVAL '2 days'), ('recent', '{id}', NOW() - INTERVAL '1 hour')"
    )))
    .execute(&app.db.pool)
    .await
    .unwrap();
    assert_eq!(pulse_panel::jobs::infra::cleanup_enroll_tokens(&app.db.pool).await.unwrap(), 1);
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM enroll_tokens").fetch_one(&app.db.pool).await.unwrap();
    assert_eq!(left, 3);
}
