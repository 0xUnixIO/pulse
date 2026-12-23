//! 入站、接入地址、入站的用户分配、中转落地选项。

mod common;

use axum::http::{Method, StatusCode};
use base64::Engine;
use common::TestApp;
use serde_json::{Value, json};

async fn node(app: &TestApp, name: &str) -> String {
    let (s, v) = app.call(Method::POST, "/v1/nodes", Some(json!({"name": name}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v["id"].as_str().unwrap().to_string()
}

async fn inbound(app: &TestApp, body: Value) -> Value {
    let (s, v) = app.call(Method::POST, "/v1/inbounds", Some(body)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v
}

async fn users(app: &TestApp, names: &[&str]) {
    for n in names {
        sqlx::query(
            "INSERT INTO users (id, username, status, created_at, secret, password, is_admin) VALUES ($1, $1, 'active', '2026-01-01T00:00:00Z', '', '', FALSE)",
        )
        .bind(n)
        .execute(&app.db.pool)
        .await
        .unwrap();
    }
}

fn err(v: &Value) -> &str {
    v["error"].as_str().unwrap_or_default()
}

#[tokio::test]
async fn create_validate_and_update_inbounds() {
    let app = TestApp::new().await;
    assert_eq!(app.get("/v1/inbounds").await.0, StatusCode::UNAUTHORIZED);
    let app = app.admin().await;
    let n1 = node(&app, "n1").await;
    let n2 = node(&app, "n2").await;

    for (body, status, msg) in [
        (json!({"protocol": "shadowsocks", "port": 1}), StatusCode::BAD_REQUEST, "node_id and protocol are required"),
        (
            json!({"node_id": n1, "protocol": "vless", "port": 443}),
            StatusCode::BAD_REQUEST,
            "unsupported protocol: vless (supported: anytls, nyx, shadowsocks, tsubasa)",
        ),
        (json!({"node_id": n1, "protocol": "shadowsocks", "port": 70000}), StatusCode::BAD_REQUEST, "port must be between 1 and 65535"),
        (json!({"node_id": n1, "protocol": "shadowsocks"}), StatusCode::BAD_REQUEST, "port must be between 1 and 65535"),
        (json!({"node_id": "ghost", "protocol": "anytls"}), StatusCode::BAD_REQUEST, "node not found"),
        (json!({"node_id": n1, "protocol": "shadowsocks", "port": 8388, "method": "aes-256-gcm"}), StatusCode::BAD_REQUEST, ""),
        (json!({"node_id": n1, "protocol": "shadowsocks", "port": 8388, "password": "short"}), StatusCode::BAD_REQUEST, ""),
        (json!({"node_id": n1, "protocol": "shadowsocks", "port": 8388, "relay_to": n2}), StatusCode::BAD_REQUEST, "only anytls inbounds can relay"),
    ] {
        let (s, v) = app.call(Method::POST, "/v1/inbounds", Some(body.clone())).await;
        assert_eq!(s, status, "{body} -> {v}");
        if !msg.is_empty() {
            assert_eq!(err(&v), msg);
        }
    }

    // SS：缺省加密方式，生成服务端密钥，标签按端口
    let changes = app.state.subscribe_changes();
    let (s, v) = app.call(Method::POST, "/v1/inbounds", Some(json!({"node_id": n1, "protocol": "shadowsocks", "port": 8388, "traffic_rate": 0}))).await;
    assert_eq!((s, err(&v)), (StatusCode::BAD_REQUEST, "invalid traffic_rate"));
    let ss = inbound(&app, json!({"node_id": n1, "protocol": "shadowsocks", "port": 8388, "domain": ""})).await;
    assert!(changes.has_changed().unwrap());
    assert_eq!(
        (ss["method"].as_str(), ss["tag"].as_str(), ss["traffic_rate"].as_f64(), ss["relay_to"].clone()),
        (Some("2022-blake3-aes-128-gcm"), Some("shadowsocks-8388"), Some(1.0), Value::Null)
    );
    let key = base64::engine::general_purpose::STANDARD.decode(ss["password"].as_str().unwrap()).unwrap();
    assert_eq!(key.len(), 16);
    let ss_id = ss["id"].as_str().unwrap().to_string();

    // AnyTLS：走节点的 TLS 入口，没有自己的端口；不认识的字段忽略，method/password 不留
    let at = inbound(
        &app,
        json!({"node_id": n1, "protocol": "anytls", "port": 443, "method": "x", "password": "y", "reality_private_key": "k", "traffic_rate": 2.5}),
    )
    .await;
    assert!(at.get("method").is_none() && at.get("password").is_none() && at.get("reality_private_key").is_none());
    assert_eq!((at["traffic_rate"].as_f64(), at["port"].as_i64()), (Some(2.5), Some(0)));
    let at_id = at["id"].as_str().unwrap().to_string();
    let at_tag = at["tag"].as_str().unwrap().to_string();
    assert_eq!(at_tag, format!("anytls-{}", &at_id[at_id.len() - 6..]));

    // 同一节点上端口、标签冲突；AnyTLS 都是 0 不算冲突
    let (s, v) = app.call(Method::POST, "/v1/inbounds", Some(json!({"node_id": n1, "protocol": "shadowsocks", "port": 8388}))).await;
    assert_eq!((s, err(&v)), (StatusCode::CONFLICT, "port 8388 is already used by inbound shadowsocks-8388 on this node"));
    let (s, v) = app.call(Method::POST, "/v1/inbounds", Some(json!({"node_id": n1, "protocol": "anytls", "tag": at_tag}))).await;
    assert_eq!((s, err(&v)), (StatusCode::CONFLICT, format!("tag {at_tag} is already used on this node").as_str()));
    inbound(&app, json!({"node_id": n1, "protocol": "anytls"})).await;
    // 别的节点上同端口没问题
    inbound(&app, json!({"node_id": n2, "protocol": "shadowsocks", "port": 8388})).await;
    let key256 = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
    let ss256 = inbound(&app, json!({"node_id": n2, "protocol": "shadowsocks", "port": 9000, "method": "2022-blake3-aes-256-gcm", "password": key256})).await;
    assert_eq!(ss256["password"], key256.as_str());

    // 列表、按节点过滤、用户数
    users(&app, &["u1"]).await;
    let (s, _) = app.call(Method::PUT, &format!("/v1/inbounds/{ss_id}/users"), Some(json!({"user_ids": ["u1"]}))).await;
    assert_eq!(s, StatusCode::OK);
    let (s, v) = app.get("/v1/inbounds").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["inbounds"].as_array().unwrap().len(), 5);
    assert_eq!(v["user_counts"][&ss_id], 1);
    let (_, v) = app.get(&format!("/v1/inbounds?node_id={n1}")).await;
    let ports: Vec<i64> = v["inbounds"].as_array().unwrap().iter().map(|i| i["port"].as_i64().unwrap()).collect();
    assert_eq!(ports, vec![0, 0, 8388]);
    assert_eq!(app.get(&format!("/v1/inbounds/{at_id}")).await.1["tag"], at_tag.as_str());
    let (s, v) = app.get("/v1/inbounds/nope").await;
    assert_eq!((s, err(&v)), (StatusCode::NOT_FOUND, "inbound not found"));

    // 部分更新：只改倍率，其余不变；倍率必须大于 0、不超过 100
    let (s, v) = app.call(Method::PUT, &format!("/v1/inbounds/{ss_id}"), Some(json!({"traffic_rate": 3}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["traffic_rate"].as_f64(), v["password"].clone()), (Some(3.0), ss["password"].clone()));
    for bad in [json!(0), json!(-1), json!(101)] {
        let (s, v) = app.call(Method::PUT, &format!("/v1/inbounds/{ss_id}"), Some(json!({"traffic_rate": bad}))).await;
        assert_eq!((s, err(&v)), (StatusCode::BAD_REQUEST, "invalid traffic_rate"));
    }
    assert_eq!(app.get(&format!("/v1/inbounds/{ss_id}")).await.1["traffic_rate"].as_f64(), Some(3.0));

    // 每用户限速：默认不限；设置后只改它；null 清除；超出范围报错
    assert_eq!(v["user_speed_mbps"], Value::Null);
    let (s, v) = app.call(Method::PUT, &format!("/v1/inbounds/{ss_id}"), Some(json!({"user_speed_mbps": 5}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["user_speed_mbps"].as_i64(), v["traffic_rate"].as_f64()), (Some(5), Some(3.0)));
    let stored: Option<i32> = sqlx::query_scalar("SELECT user_speed_mbps FROM inbounds WHERE id = $1").bind(&ss_id).fetch_one(&app.db.pool).await.unwrap();
    assert_eq!(stored, Some(5));
    let (_, v) = app.call(Method::PUT, &format!("/v1/inbounds/{ss_id}"), Some(json!({"traffic_rate": 3}))).await;
    assert_eq!(v["user_speed_mbps"].as_i64(), Some(5), "没传的字段不变");
    let (_, v) = app.call(Method::PUT, &format!("/v1/inbounds/{ss_id}"), Some(json!({"user_speed_mbps": null}))).await;
    assert_eq!(v["user_speed_mbps"], Value::Null);
    for bad in [json!(0), json!(-1), json!(100_001)] {
        let (s, v) = app.call(Method::PUT, &format!("/v1/inbounds/{ss_id}"), Some(json!({"user_speed_mbps": bad}))).await;
        assert_eq!((s, err(&v)), (StatusCode::BAD_REQUEST, "user_speed_mbps must be between 1 and 100000, or null for no limit"));
    }
    // 高速额度：两个值一起设、一起清；只改别的字段时保留
    let (s, v) = app.call(Method::PUT, &format!("/v1/inbounds/{ss_id}"), Some(json!({"user_burst_mb": 2048, "user_burst_mbps": 3}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["user_burst_mb"].as_i64(), v["user_burst_mbps"].as_i64()), (Some(2048), Some(3)));
    let (_, v) = app.call(Method::PUT, &format!("/v1/inbounds/{ss_id}"), Some(json!({"traffic_rate": 2.0}))).await;
    assert_eq!((v["user_burst_mb"].as_i64(), v["user_burst_mbps"].as_i64()), (Some(2048), Some(3)), "没传的字段不变");
    let (s, v) = app.call(Method::PUT, &format!("/v1/inbounds/{ss_id}"), Some(json!({"user_burst_mb": null}))).await;
    assert_eq!((s, err(&v)), (StatusCode::BAD_REQUEST, "user_burst_mb and user_burst_mbps must be set together, or both null"));
    for (mb, mbps, msg) in [
        (json!(0), json!(3), "user_burst_mb must be between 1 and 100000000"),
        (json!(2048), json!(0), "user_burst_mbps must be between 1 and 100000"),
        (json!(2048), json!(100_001), "user_burst_mbps must be between 1 and 100000"),
    ] {
        let (s, v) = app.call(Method::PUT, &format!("/v1/inbounds/{ss_id}"), Some(json!({"user_burst_mb": mb, "user_burst_mbps": mbps}))).await;
        assert_eq!((s, err(&v)), (StatusCode::BAD_REQUEST, msg));
    }
    let (_, v) = app.call(Method::PUT, &format!("/v1/inbounds/{ss_id}"), Some(json!({"user_burst_mb": null, "user_burst_mbps": null}))).await;
    assert_eq!((v["user_burst_mb"].clone(), v["user_burst_mbps"].clone()), (Value::Null, Value::Null));
    // 外部转发出口：统一写成 CIDR、去重；范围太大或写错都拒绝；清空用空数组
    let body = json!({"forwarders": ["154.83.1.2", " 154.83.1.2/32 ", "2001:db8::1/48", ""]});
    let (s, v) = app.call(Method::PUT, &format!("/v1/inbounds/{ss_id}"), Some(body)).await;
    assert_eq!((s, v["forwarders"].clone()), (StatusCode::OK, json!(["154.83.1.2/32", "2001:db8::/48"])), "{v}");
    let (_, v) = app.call(Method::PUT, &format!("/v1/inbounds/{ss_id}"), Some(json!({"traffic_rate": 2.0}))).await;
    assert_eq!(v["forwarders"], json!(["154.83.1.2/32", "2001:db8::/48"]), "没传的字段不变");
    for (bad, msg) in [
        ("10.0.0.0/8", "forwarders: 10.0.0.0/8 is too wide (at least /16)"),
        ("2001:db8::/16", "forwarders: 2001:db8::/16 is too wide (at least /32)"),
        ("zf-exit", "forwarders: zf-exit is not an IP address or CIDR"),
    ] {
        let (s, v) = app.call(Method::PUT, &format!("/v1/inbounds/{ss_id}"), Some(json!({"forwarders": [bad]}))).await;
        assert_eq!((s, err(&v)), (StatusCode::BAD_REQUEST, msg));
    }
    let (_, v) = app.call(Method::PUT, &format!("/v1/inbounds/{ss_id}"), Some(json!({"forwarders": []}))).await;
    assert_eq!(v["forwarders"], json!([]));
    let at = inbound(&app, json!({"node_id": n1, "protocol": "anytls", "forwarders": ["154.83.1.2"]})).await;
    assert_eq!(at["forwarders"], json!([]), "AnyTLS 走共用的 TLS 入口，不收转发出口");
    // 伪装网站：只收域名，只用于 Tsubasa；写进节点配置和订阅
    let ts = inbound(&app, json!({"node_id": n1, "protocol": "tsubasa", "port": 9200, "site": " WWW.Example.com "})).await;
    assert_eq!(ts["site"], "www.example.com");
    let ts_id = ts["id"].as_str().unwrap().to_string();
    for bad in ["https://a.com", "a.com:443", "1.2.3.4", "localhost", "a..com"] {
        let (s, v) = app.call(Method::PUT, &format!("/v1/inbounds/{ts_id}"), Some(json!({"site": bad}))).await;
        assert_eq!((s, err(&v)), (StatusCode::BAD_REQUEST, "site must be a domain name"), "{bad}");
    }
    let (_, v) = app.call(Method::PUT, &format!("/v1/inbounds/{ts_id}"), Some(json!({"site": ""}))).await;
    assert_eq!(v["site"], "");
    let at = inbound(&app, json!({"node_id": n1, "protocol": "anytls", "site": "a.com"})).await;
    assert_eq!(at["site"], "");

    let (s, v) = app.call(Method::PUT, &format!("/v1/inbounds/{ss_id}"), Some(json!({"protocol": ""}))).await;
    assert_eq!((s, err(&v)), (StatusCode::BAD_REQUEST, "node_id and protocol are required"));
    inbound(&app, json!({"node_id": n1, "protocol": "shadowsocks", "port": 9100})).await;
    let (s, _) = app.call(Method::PUT, &format!("/v1/inbounds/{ss_id}"), Some(json!({"port": 9100}))).await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, _) = app.call(Method::PUT, "/v1/inbounds/nope", Some(json!({"port": 1}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // 换节点（标签在新节点上要唯一）：授权跟着入站走
    let (s, v) = app.call(Method::PUT, &format!("/v1/inbounds/{ss_id}"), Some(json!({"node_id": n2, "port": 8389, "tag": "ss-moved"}))).await;
    assert_eq!((s, v["node_id"].as_str()), (StatusCode::OK, Some(n2.as_str())), "{v}");
    assert_eq!(app.get(&format!("/v1/inbounds/{ss_id}/users")).await.1["user_ids"], json!(["u1"]));
}

#[tokio::test]
async fn relays_point_at_a_landing_node() {
    let app = TestApp::new().await.admin().await;
    let landing_node = node(&app, "Tokyo").await;
    let relay_node = node(&app, "HK").await;
    let bare_node = node(&app, "Bare").await;
    users(&app, &["alice"]).await;

    // 可选的落地：有 Shadowsocks 入站能接收中转的节点
    let (s, v) = app.get("/v1/inbounds/relay-targets").await;
    assert_eq!((s, v), (StatusCode::OK, json!({"nodes": []})));
    let landing = inbound(&app, json!({"node_id": landing_node, "protocol": "shadowsocks", "port": 8388})).await;
    let landing_id = landing["id"].as_str().unwrap().to_string();
    app.call(Method::PUT, &format!("/v1/inbounds/{landing_id}/users"), Some(json!({"user_ids": ["alice"]}))).await;
    assert_eq!(app.get("/v1/inbounds/relay-targets").await.1, json!({"nodes": [{"id": landing_node, "name": "Tokyo"}]}));

    let relay = inbound(&app, json!({"node_id": relay_node, "protocol": "anytls", "relay_to": landing_node})).await;
    assert_eq!(relay["relay_to"], landing_node.as_str());
    let relay_id = relay["id"].as_str().unwrap().to_string();
    let relay_tag = relay["tag"].as_str().unwrap().to_string();

    for (target, msg) in [
        (json!(relay_node), "an inbound cannot relay to its own node"),
        (json!("ghost"), "relay target node not found"),
        (json!(bare_node), "the landing node has no shadowsocks inbound to receive relayed connections"),
    ] {
        let (s, v) = app.call(Method::PUT, &format!("/v1/inbounds/{relay_id}"), Some(json!({"relay_to": target}))).await;
        assert_eq!((s, err(&v)), (StatusCode::BAD_REQUEST, msg));
    }

    // 落地上唯一能接收中转的入站：不能删、不能挪走，落地节点也删不掉；落地上的用户可以随便增减
    let (s, v) = app.call(Method::DELETE, &format!("/v1/inbounds/{landing_id}"), None).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert!(err(&v).contains(&relay_tag), "{v}");
    let (s, _) = app.call(Method::PUT, &format!("/v1/inbounds/{landing_id}"), Some(json!({"node_id": bare_node}))).await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, v) = app.call(Method::DELETE, &format!("/v1/nodes/{landing_node}"), None).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    let (s, v) = app.call(Method::PUT, &format!("/v1/inbounds/{landing_id}/users"), Some(json!({"user_ids": []}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // 再加一个就可以删原来那个
    let spare = inbound(&app, json!({"node_id": landing_node, "protocol": "shadowsocks", "port": 8389})).await;
    let (s, _) = app.call(Method::DELETE, &format!("/v1/inbounds/{landing_id}"), None).await;
    assert_eq!(s, StatusCode::OK);

    // 改回直连后，最后一个也能删
    let (s, v) = app.call(Method::PUT, &format!("/v1/inbounds/{relay_id}"), Some(json!({"relay_to": null}))).await;
    assert_eq!((s, v["relay_to"].clone()), (StatusCode::OK, Value::Null), "{v}");
    let (s, _) = app.call(Method::DELETE, &format!("/v1/inbounds/{}", spare["id"].as_str().unwrap()), None).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn inbound_users_and_delete_cascade() {
    let app = TestApp::new().await.admin().await;
    let n = node(&app, "n").await;
    users(&app, &["u1", "u2"]).await;
    let ib = inbound(&app, json!({"node_id": n, "protocol": "shadowsocks", "port": 8388, "method": "2022-blake3-chacha20-poly1305"})).await;
    let id = ib["id"].as_str().unwrap().to_string();

    let (s, v) = app.get("/v1/inbounds/nope/users").await;
    assert_eq!((s, err(&v)), (StatusCode::NOT_FOUND, "inbound not found"));
    let changes = app.state.subscribe_changes();
    let (s, v) = app.call(Method::PUT, &format!("/v1/inbounds/{id}/users"), Some(json!({"user_ids": ["u1", "u2", "ghost", "u1"]}))).await;
    assert_eq!((s, v), (StatusCode::OK, json!({"ok": true})));
    assert!(changes.has_changed().unwrap());
    let (_, v) = app.get(&format!("/v1/inbounds/{id}/users")).await;
    assert_eq!(v["user_ids"], json!(["u1", "u2"]));
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT id, user_id FROM user_inbounds WHERE inbound_id = $1 ORDER BY user_id").bind(&id).fetch_all(&app.db.pool).await.unwrap();
    assert_eq!(rows.iter().map(|r| r.1.as_str()).collect::<Vec<_>>(), ["u1", "u2"]);

    // 取消 u1，u2 的授权记录不动
    app.call(Method::PUT, &format!("/v1/inbounds/{id}/users"), Some(json!({"user_ids": ["u2"]}))).await;
    let left: Vec<(String, String)> =
        sqlx::query_as("SELECT id, user_id FROM user_inbounds WHERE inbound_id = $1").bind(&id).fetch_all(&app.db.pool).await.unwrap();
    assert_eq!(left, vec![rows[1].clone()]);

    // 通过用户组获得的分开列出，这里的勾选不动它
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO user_inbounds (id, user_id, inbound_id, created_at, group_id) VALUES ('via-g', 'u1', '{id}', '', 'g9')"
    )))
    .execute(&app.db.pool)
    .await
    .unwrap();
    let (_, v) = app.get(&format!("/v1/inbounds/{id}/users")).await;
    assert_eq!((v["user_ids"].clone(), v["group_user_ids"].clone()), (json!(["u2"]), json!(["u1"])));
    app.call(Method::PUT, &format!("/v1/inbounds/{id}/users"), Some(json!({"user_ids": []}))).await;
    let left: Vec<String> = sqlx::query_scalar("SELECT id FROM user_inbounds WHERE inbound_id = $1").bind(&id).fetch_all(&app.db.pool).await.unwrap();
    assert_eq!(left, ["via-g"]);

    // 删除入站：接入地址、授权、排除记录、用户组里的引用一起清掉
    let (_, h) = app.call(Method::POST, "/v1/hosts", Some(json!({"inbound_id": id, "address": "a.example", "port": 8388}))).await;
    let p = &app.db.pool;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO user_host_exclusions (user_id, host_id) VALUES ('u2', '{}');
         INSERT INTO user_groups (id, name, inbound_ids) VALUES ('g1', 'g', 'x,{id}'), ('g2', 'g', 'y');",
        h["id"].as_str().unwrap()
    )))
    .execute(p)
    .await
    .unwrap();
    let (s, v) = app.call(Method::DELETE, &format!("/v1/inbounds/{id}"), None).await;
    assert_eq!((s, v), (StatusCode::OK, json!({"deleted": true})));
    for table in ["inbounds", "hosts", "user_inbounds", "user_host_exclusions"] {
        let n: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}"))).fetch_one(p).await.unwrap();
        assert_eq!(n, 0, "{table}");
    }
    let groups: Vec<String> = sqlx::query_scalar("SELECT inbound_ids FROM user_groups ORDER BY id").fetch_all(p).await.unwrap();
    assert_eq!(groups, vec!["x", "y"]);
    let (s, v) = app.call(Method::DELETE, &format!("/v1/inbounds/{id}"), None).await;
    assert_eq!((s, err(&v)), (StatusCode::NOT_FOUND, "inbound not found"));
}

#[tokio::test]
async fn hosts_crud() {
    let app = TestApp::new().await.admin().await;
    let n = node(&app, "n").await;
    let ib = inbound(&app, json!({"node_id": n, "protocol": "anytls"})).await;
    let ib_id = ib["id"].as_str().unwrap().to_string();

    for (body, status, msg) in [
        (json!({"inbound_id": ib_id}), StatusCode::BAD_REQUEST, "inbound_id and address are required"),
        (json!({"inbound_id": "ghost", "address": "a", "port": 443}), StatusCode::NOT_FOUND, "inbound not found"),
        (json!({"inbound_id": ib_id, "address": "a", "port": 70000}), StatusCode::BAD_REQUEST, "port must be between 1 and 65535"),
        (json!({"inbound_id": ib_id, "address": "a"}), StatusCode::BAD_REQUEST, "port must be between 1 and 65535"),
    ] {
        let (s, v) = app.call(Method::POST, "/v1/hosts", Some(body)).await;
        assert_eq!((s, err(&v)), (status, msg));
    }

    // 前端新建时提交的字段
    let changes = app.state.subscribe_changes();
    let body = json!({"inbound_id": ib_id, "address": " cdn.example.com ", "port": 443, "sni": "", "country": "JP", "region": "Tokyo",
        "network": "", "entry": "", "tags": "", "reality_public_key": "x"});
    let (s, h) = app.call(Method::POST, "/v1/hosts", Some(body)).await;
    assert_eq!(s, StatusCode::OK, "{h}");
    assert!(changes.has_changed().unwrap());
    assert_eq!((h["address"].as_str(), h["remark"].as_str(), h["port"].as_i64()), (Some("cdn.example.com"), Some(""), Some(443)));
    assert!(h.get("reality_public_key").is_none());
    let hid = h["id"].as_str().unwrap().to_string();
    sqlx::query("UPDATE hosts SET remark = 'keep me', region = 'Osaka' WHERE id = $1").bind(&hid).execute(&app.db.pool).await.unwrap();

    // 编辑：前端不带 remark、region，应保持
    let (s, h) = app.call(Method::PUT, &format!("/v1/hosts/{hid}"), Some(json!({"inbound_id": ib_id, "address": "b.example.com", "port": 8443}))).await;
    assert_eq!(s, StatusCode::OK, "{h}");
    assert_eq!((h["remark"].as_str(), h["region"].as_str(), h["port"].as_i64()), (Some("keep me"), Some("Osaka"), Some(8443)));
    let (s, v) = app.call(Method::PUT, &format!("/v1/hosts/{hid}"), Some(json!({"inbound_id": "ghost"}))).await;
    assert_eq!((s, err(&v)), (StatusCode::NOT_FOUND, "inbound not found"));
    let (s, v) = app.call(Method::PUT, "/v1/hosts/nope", Some(json!({}))).await;
    assert_eq!((s, err(&v)), (StatusCode::NOT_FOUND, "host not found"));

    assert_eq!(app.get(&format!("/v1/hosts/{hid}")).await.1["address"], "b.example.com");
    assert_eq!(app.get("/v1/hosts").await.1["hosts"].as_array().unwrap().len(), 1);
    assert_eq!(app.get(&format!("/v1/hosts?inbound_id={ib_id}")).await.1["hosts"][0]["id"], hid.as_str());
    assert_eq!(app.get("/v1/hosts?inbound_id=other").await.1["hosts"], json!([]));
    let (s, v) = app.get(&format!("/v1/inbounds/{ib_id}/hosts")).await;
    assert_eq!((s, v["hosts"][0]["id"].as_str()), (StatusCode::OK, Some(hid.as_str())));
    assert_eq!(app.get("/v1/inbounds/nope/hosts").await.0, StatusCode::NOT_FOUND);

    sqlx::query("INSERT INTO users (id, username, status, created_at, secret, password, is_admin) VALUES ('u1', 'u1', 'active', '', '', '', FALSE)")
        .execute(&app.db.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO user_host_exclusions (user_id, host_id) VALUES ('u1', $1)").bind(&hid).execute(&app.db.pool).await.unwrap();
    let (s, v) = app.call(Method::DELETE, &format!("/v1/hosts/{hid}"), None).await;
    assert_eq!((s, v), (StatusCode::OK, json!({"deleted": true})));
    let ex: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_host_exclusions").fetch_one(&app.db.pool).await.unwrap();
    assert_eq!(ex, 0);
    let (s, v) = app.call(Method::DELETE, &format!("/v1/hosts/{hid}"), None).await;
    assert_eq!((s, err(&v)), (StatusCode::NOT_FOUND, "host not found"));
}
