//! 域名：Cloudflare 域名和 DNS 记录（对着本地的假 Cloudflare）、节点域名表、全局 Cloudflare 令牌。

mod common;

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, OnceLock};

use axum::Router;
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use common::TestApp;
use serde_json::{Value, json};

// ─── 假 Cloudflare ─────────────────────────────────────────────────────
// 整个测试进程共用一个，按令牌区分账号，各测试用自己的令牌互不干扰。

#[derive(Default)]
struct Account {
    /// 账号级令牌过不了 /user/tokens/verify，但能正常调用其他接口。
    account_token: bool,
    zones: Vec<Value>,
    records: HashMap<String, Vec<Value>>,
}

static ACCOUNTS: LazyLock<Mutex<HashMap<String, Account>>> = LazyLock::new(Default::default);
static NEXT_ID: LazyLock<Mutex<u64>> = LazyLock::new(Default::default);

fn ok(result: Value, info: Option<Value>) -> Response {
    let mut body = json!({"success": true, "errors": [], "messages": [], "result": result});
    if let Some(i) = info {
        body["result_info"] = i;
    }
    axum::Json(body).into_response()
}

fn fail(status: StatusCode, code: i64, msg: &str) -> Response {
    (status, axum::Json(json!({"success": false, "errors": [{"code": code, "message": msg}], "messages": [], "result": null}))).into_response()
}

fn token(h: &HeaderMap) -> String {
    h.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("").to_string()
}

fn page(items: Vec<Value>, q: &HashMap<String, String>) -> Response {
    let per: usize = q.get("per_page").and_then(|v| v.parse().ok()).unwrap_or(20);
    let page: usize = q.get("page").and_then(|v| v.parse().ok()).unwrap_or(1);
    let total_pages = items.len().div_ceil(per).max(1);
    let slice: Vec<Value> = items.into_iter().skip((page - 1) * per).take(per).collect();
    ok(Value::Array(slice), Some(json!({"page": page, "per_page": per, "total_pages": total_pages})))
}

fn with_account(h: &HeaderMap, f: impl FnOnce(&mut Account) -> Response) -> Response {
    let mut accounts = ACCOUNTS.lock().unwrap();
    match accounts.get_mut(&token(h)) {
        Some(a) => f(a),
        None => fail(StatusCode::FORBIDDEN, 9109, "Unauthorized to access requested resource"),
    }
}

fn fake_router() -> Router {
    Router::new()
        .route(
            "/client/v4/user/tokens/verify",
            get(|h: HeaderMap| async move {
                let accounts = ACCOUNTS.lock().unwrap();
                match accounts.get(&token(&h)) {
                    Some(a) if !a.account_token => ok(json!({"id": "t", "status": "active"}), None),
                    _ => fail(StatusCode::UNAUTHORIZED, 1000, "Invalid API Token"),
                }
            }),
        )
        .route("/client/v4/zones", get(|h: HeaderMap, Query(q): Query<HashMap<String, String>>| async move { with_account(&h, |a| page(a.zones.clone(), &q)) }))
        .route(
            "/client/v4/zones/{zone}/dns_records",
            get(|h: HeaderMap, Path(zone): Path<String>, Query(q): Query<HashMap<String, String>>| async move {
                with_account(&h, |a| {
                    let recs: Vec<Value> = a
                        .records
                        .get(&zone)
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|r| q.get("type").is_none_or(|t| r["type"] == t.as_str()) && q.get("name").is_none_or(|n| r["name"] == n.as_str()))
                        .collect();
                    page(recs, &q)
                })
            })
            .post(|h: HeaderMap, Path(zone): Path<String>, axum::Json(mut rec): axum::Json<Value>| async move {
                with_account(&h, |a| {
                    let kind = rec["type"].as_str().unwrap_or("");
                    if !["A", "AAAA", "CNAME", "TXT"].contains(&kind) {
                        return fail(StatusCode::BAD_REQUEST, 9005, "Invalid DNS record type");
                    }
                    let zone_name = a.zones.iter().find(|z| z["id"] == zone.as_str()).and_then(|z| z["name"].as_str()).unwrap_or("").to_string();
                    let name = rec["name"].as_str().unwrap_or("").to_string();
                    if !name.ends_with(&zone_name) {
                        rec["name"] = json!(format!("{name}.{zone_name}"));
                    }
                    let mut next = NEXT_ID.lock().unwrap();
                    *next += 1;
                    rec["id"] = json!(format!("rec{:04}", *next));
                    rec["zone_id"] = json!(zone);
                    if rec.get("comment").is_none() {
                        rec["comment"] = Value::Null;
                    }
                    a.records.entry(zone).or_default().push(rec.clone());
                    ok(rec, None)
                })
            }),
        )
        .route(
            "/client/v4/zones/{zone}/dns_records/{id}",
            get(|h: HeaderMap, Path((zone, id)): Path<(String, String)>| async move {
                with_account(&h, |a| match a.records.get(&zone).and_then(|rs| rs.iter().find(|r| r["id"] == id.as_str())) {
                    Some(r) => ok(r.clone(), None),
                    None => fail(StatusCode::NOT_FOUND, 81044, "Record does not exist."),
                })
            })
            .patch(|h: HeaderMap, Path((zone, id)): Path<(String, String)>, axum::Json(patch): axum::Json<Value>| async move {
                with_account(&h, |a| match a.records.get_mut(&zone).and_then(|rs| rs.iter_mut().find(|r| r["id"] == id.as_str())) {
                    Some(r) => {
                        for (k, v) in patch.as_object().unwrap() {
                            r[k] = v.clone();
                        }
                        ok(r.clone(), None)
                    }
                    None => fail(StatusCode::NOT_FOUND, 81044, "Record does not exist."),
                })
            })
            .delete(|h: HeaderMap, Path((zone, id)): Path<(String, String)>| async move {
                with_account(&h, |a| {
                    let rs = a.records.entry(zone).or_default();
                    let before = rs.len();
                    rs.retain(|r| r["id"] != id.as_str());
                    if rs.len() == before { fail(StatusCode::NOT_FOUND, 81044, "Record does not exist.") } else { ok(json!({"id": id}), None) }
                })
            }),
        )
}

/// 启动（只一次）假 Cloudflare，面板的 Cloudflare 客户端改用它。
fn fake_cloudflare() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(async move {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                tx.send(listener.local_addr().unwrap()).unwrap();
                axum::serve(listener, fake_router()).await.unwrap();
            });
        });
        let addr = rx.recv().unwrap();
        pulse_panel::cloudflare::set_api_base(format!("http://{addr}/client/v4"));
    });
}

fn add_account(token: &str, account_token: bool, zones: Vec<Value>, records: Vec<(&str, Value)>) {
    let mut a = Account { account_token, zones, ..Default::default() };
    for (zone, r) in records {
        a.records.entry(zone.to_string()).or_default().push(r);
    }
    ACCOUNTS.lock().unwrap().insert(token.to_string(), a);
}

fn record(id: &str, kind: &str, name: &str, content: &str) -> Value {
    json!({"id": id, "type": kind, "name": name, "content": content, "ttl": 1, "proxied": false, "comment": null, "zone_id": "z", "meta": {}})
}

fn fake_records(token: &str, zone: &str) -> Vec<Value> {
    ACCOUNTS.lock().unwrap()[token].records.get(zone).cloned().unwrap_or_default()
}

fn err(v: &Value) -> &str {
    v["error"].as_str().unwrap_or_default()
}

async fn add_domain(app: &TestApp, token: &str, zone_id: &str, zone_name: &str) -> String {
    let (s, v) = app.call(Method::POST, "/v1/cf-domains", Some(json!({"cf_token": token, "zone_id": zone_id, "zone_name": zone_name, "remark": "r"}))).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    v["id"].as_str().unwrap().to_string()
}

async fn node_domain_rows(app: &TestApp) -> Vec<(String, String, String)> {
    sqlx::query_as("SELECT fqdn, COALESCE(node_id, ''), content FROM node_domains ORDER BY fqdn").fetch_all(&app.db.pool).await.unwrap()
}

// ─── 测试 ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn global_cf_token_is_masked() {
    let app = TestApp::new().await;
    assert_eq!(app.get("/v1/settings/cf-token").await.0, StatusCode::UNAUTHORIZED);
    let app = app.admin().await;
    assert_eq!(app.get("/v1/settings/cf-token").await.1, json!({"has_token": false, "token": ""}));

    let (s, v) = app.call(Method::PUT, "/v1/settings/cf-token", Some(json!({"token": " abcd1234567890wxyz "}))).await;
    assert_eq!((s, v), (StatusCode::OK, json!({"ok": true})));
    assert_eq!(app.get("/v1/settings/cf-token").await.1, json!({"has_token": true, "token": "abcd****wxyz"}));
    let stored = || async { pulse_panel::model::settings::get_or_empty(&app.db.pool, "cf_token").await.unwrap() };
    assert_eq!(stored().await, "abcd1234567890wxyz");

    // 页面把脱敏值原样提交回来：不改
    app.call(Method::PUT, "/v1/settings/cf-token", Some(json!({"token": "abcd****wxyz"}))).await;
    assert_eq!(stored().await, "abcd1234567890wxyz");
    app.call(Method::PUT, "/v1/settings/cf-token", Some(json!({"token": "new-token-123456"}))).await;
    assert_eq!(stored().await, "new-token-123456");
    app.call(Method::PUT, "/v1/settings/cf-token", Some(json!({"token": ""}))).await;
    assert_eq!(app.get("/v1/settings/cf-token").await.1["has_token"], false);
}

#[tokio::test]
async fn verify_token_and_manage_cf_domains() {
    fake_cloudflare();
    let zones: Vec<Value> = (0..120).map(|i| json!({"id": format!("zone{i:03}"), "name": format!("d{i}.example"), "status": "active", "plan": {}})).collect();
    add_account("tok-verify", false, zones, vec![]);
    add_account("tok-account", true, vec![json!({"id": "zacct", "name": "acct.example", "status": "pending"})], vec![]);
    let app = TestApp::new().await.admin().await;

    let (s, v) = app.call(Method::POST, "/v1/cf-domains/verify-token", Some(json!({"cf_token": " "}))).await;
    assert_eq!((s, err(&v)), (StatusCode::BAD_REQUEST, "cf_token is required"));
    let (s, v) = app.call(Method::POST, "/v1/cf-domains/verify-token", Some(json!({"cf_token": "nope"}))).await;
    assert_eq!((s, err(&v)), (StatusCode::BAD_REQUEST, "token verification failed: cloudflarex: API 错误: [1000] Invalid API Token"));
    // 翻页拿到全部 120 个
    let (s, v) = app.call(Method::POST, "/v1/cf-domains/verify-token", Some(json!({"cf_token": "tok-verify"}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let zones = v["zones"].as_array().unwrap();
    assert_eq!(zones.len(), 120);
    assert_eq!(zones[119], json!({"id": "zone119", "name": "d119.example", "status": "active"}));
    // 账号级令牌：verify 不通过，但能列出域名
    let (s, v) = app.call(Method::POST, "/v1/cf-domains/verify-token", Some(json!({"cf_token": "tok-account"}))).await;
    assert_eq!((s, v["zones"][0]["id"].as_str()), (StatusCode::OK, Some("zacct")));

    for (body, msg) in [
        (json!({"cf_token": "t", "zone_id": "", "zone_name": "x"}), "cf_token, zone_id and zone_name are required"),
        (json!({"cf_token": "t", "zone_id": "../x", "zone_name": "x"}), "invalid zone_id"),
    ] {
        let (s, v) = app.call(Method::POST, "/v1/cf-domains", Some(body)).await;
        assert_eq!((s, err(&v)), (StatusCode::BAD_REQUEST, msg));
    }
    let (s, v) = app
        .call(Method::POST, "/v1/cf-domains", Some(json!({"cf_token": "tok-verify-0000", "zone_id": "zone001", "zone_name": "d1.example", "remark": "main"})))
        .await;
    assert_eq!(s, StatusCode::CREATED);
    assert_eq!(v["cf_token"], "tok-****0000");
    let id = v["id"].as_str().unwrap().to_string();
    // 同一个 zone 再加一次：换令牌，不新增
    let (_, v) = app.call(Method::POST, "/v1/cf-domains", Some(json!({"cf_token": "tok-verify", "zone_id": "zone001", "zone_name": "d1.example"}))).await;
    assert_eq!(v["id"], id.as_str());
    let (s, v) = app.get("/v1/cf-domains").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["domains"], json!([{"id": id, "cf_token": "tok-****rify", "zone_id": "zone001", "zone_name": "d1.example", "remark": ""}]));

    sqlx::query("INSERT INTO node_domains (id, cf_domain_id, fqdn) VALUES ('d1', $1, 'a.d1.example')").bind(&id).execute(&app.db.pool).await.unwrap();
    let (s, v) = app.call(Method::DELETE, &format!("/v1/cf-domains/{id}"), None).await;
    assert_eq!((s, v), (StatusCode::OK, json!({"deleted": true})));
    assert!(node_domain_rows(&app).await.is_empty());
    let (s, v) = app.call(Method::DELETE, &format!("/v1/cf-domains/{id}"), None).await;
    assert_eq!((s, err(&v)), (StatusCode::NOT_FOUND, "cf domain not found"));
}

#[tokio::test]
async fn dns_records_mirror_into_node_domains() {
    fake_cloudflare();
    let zone = json!({"id": "zrec", "name": "rec.example", "status": "active"});
    let many: Vec<(&str, Value)> = (0..150).map(|i| ("zrec", record(&format!("bulk{i:03}"), "TXT", &format!("t{i}.rec.example"), "v"))).collect();
    add_account("tok-records", false, vec![zone], many);
    let app = TestApp::new().await.admin().await;
    let (_, n) = app.call(Method::POST, "/v1/nodes", Some(json!({"name": "n1", "address": "203.0.113.7"}))).await;
    let node_id = n["id"].as_str().unwrap().to_string();
    let id = add_domain(&app, "tok-records", "zrec", "rec.example").await;

    assert_eq!(app.get("/v1/cf-domains/nope/records").await.0, StatusCode::NOT_FOUND);
    let (s, v) = app.get(&format!("/v1/cf-domains/{id}/records")).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["records"].as_array().unwrap().len(), 150, "翻两页");
    assert_eq!(v["records"][0], json!({"id": "bulk000", "type": "TXT", "name": "t0.rec.example", "content": "v", "ttl": 1, "proxied": false}));

    // 新建 A 记录：按 IP 自动分给节点
    let (s, v) = app
        .call(
            Method::POST,
            &format!("/v1/cf-domains/{id}/records"),
            Some(json!({"type": "A", "name": "cdn-jp", "content": "203.0.113.7", "ttl": 0, "proxied": false, "comment": "auto"})),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!((v["name"].as_str(), v["ttl"].as_i64(), v["comment"].as_str()), (Some("cdn-jp.rec.example"), Some(1), Some("auto")));
    let rid = v["id"].as_str().unwrap().to_string();
    assert_eq!(node_domain_rows(&app).await, vec![("cdn-jp.rec.example".into(), node_id.clone(), "203.0.113.7".into())]);
    let (_, v) = app.get(&format!("/v1/cf-domains/{id}/records?type=A")).await;
    assert_eq!(v["records"].as_array().unwrap().len(), 1);

    // Cloudflare 的错误原样给管理员
    let (s, v) = app
        .call(Method::POST, &format!("/v1/cf-domains/{id}/records"), Some(json!({"type": "BAD", "name": "x", "content": "y", "ttl": 1, "proxied": false})))
        .await;
    assert_eq!((s, err(&v)), (StatusCode::INTERNAL_SERVER_ERROR, "cloudflarex: API 错误: [9005] Invalid DNS record type"));
    let (s, v) = app.call(Method::POST, &format!("/v1/cf-domains/{id}/records"), Some(json!({"type": "A", "name": "", "content": "y"}))).await;
    assert_eq!((s, err(&v)), (StatusCode::BAD_REQUEST, "type, name and content are required"));

    // 更新用 PATCH：前端不带备注，控制台里的备注保留；IP 改了匹配不到节点时保留原分配
    let body = json!({"type": "A", "name": "cdn-jp.rec.example", "content": "198.51.100.1", "ttl": 300, "proxied": true});
    let (s, v) = app.call(Method::PUT, &format!("/v1/cf-domains/{id}/records/{rid}"), Some(body)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["content"].as_str(), v["comment"].as_str(), v["proxied"].as_bool()), (Some("198.51.100.1"), Some("auto"), Some(true)));
    assert_eq!(node_domain_rows(&app).await, vec![("cdn-jp.rec.example".into(), node_id.clone(), "198.51.100.1".into())]);

    // 改名：旧名字从节点域名表去掉
    let body = json!({"type": "A", "name": "cdn-jp2.rec.example", "content": "203.0.113.7", "ttl": 1, "proxied": false});
    app.call(Method::PUT, &format!("/v1/cf-domains/{id}/records/{rid}"), Some(body)).await;
    assert_eq!(node_domain_rows(&app).await, vec![("cdn-jp2.rec.example".into(), node_id.clone(), "203.0.113.7".into())]);

    let (s, v) = app.call(Method::DELETE, &format!("/v1/cf-domains/{id}/records/bad.id"), None).await;
    assert_eq!((s, err(&v)), (StatusCode::BAD_REQUEST, "invalid record id"));
    let (s, v) = app.call(Method::DELETE, &format!("/v1/cf-domains/{id}/records/{rid}"), None).await;
    assert_eq!((s, v), (StatusCode::OK, json!({"deleted": true})));
    assert!(fake_records("tok-records", "zrec").iter().all(|r| r["id"] != rid.as_str()));
    assert!(node_domain_rows(&app).await.is_empty());
    let (s, v) = app.call(Method::DELETE, &format!("/v1/cf-domains/{id}/records/{rid}"), None).await;
    assert_eq!((s, err(&v)), (StatusCode::INTERNAL_SERVER_ERROR, "cloudflarex: API 错误: [81044] Record does not exist."));
}

#[tokio::test]
async fn sync_and_edit_node_domains() {
    fake_cloudflare();
    let zone = json!({"id": "zsync", "name": "sync.example", "status": "active"});
    add_account(
        "tok-sync",
        false,
        vec![zone],
        vec![
            ("zsync", record("r1", "A", "a.sync.example", "192.0.2.10")),
            ("zsync", record("r2", "A", "b.sync.example", "192.0.2.99")),
            ("zsync", record("r3", "CNAME", "c.sync.example", "a.sync.example")),
            ("zsync", record("r4", "TXT", "sync.example", "v=spf1")),
            ("zsync", record("r5", "AAAA", "a.sync.example", "2001:db8::1")),
        ],
    );
    let app = TestApp::new().await.admin().await;
    let (_, n1) = app.call(Method::POST, "/v1/nodes", Some(json!({"name": "n1", "address": "192.0.2.10"}))).await;
    let (_, n2) = app.call(Method::POST, "/v1/nodes", Some(json!({"name": "n2"}))).await;
    let (n1, n2) = (n1["id"].as_str().unwrap().to_string(), n2["id"].as_str().unwrap().to_string());
    let id = add_domain(&app, "tok-sync", "zsync", "sync.example").await;
    // 手动分过的 CNAME，和 Cloudflare 上已经删掉的旧记录
    sqlx::query("INSERT INTO node_domains (id, node_id, cf_domain_id, fqdn, record_type) VALUES ('m1', $1, $2, 'c.sync.example', 'CNAME'), ('old', $1, $2, 'gone.sync.example', 'A')")
        .bind(&n2)
        .bind(&id)
        .execute(&app.db.pool)
        .await
        .unwrap();

    let (s, v) = app.call(Method::POST, "/v1/node-domains/sync", Some(json!({}))).await;
    assert_eq!((s, err(&v)), (StatusCode::BAD_REQUEST, "cf_domain_id is required"));
    let (s, v) = app.call(Method::POST, "/v1/node-domains/sync", Some(json!({"cf_domain_id": "nope"}))).await;
    assert_eq!((s, err(&v)), (StatusCode::NOT_FOUND, "cf domain not found"));

    let (s, v) = app.call(Method::POST, "/v1/node-domains/sync", Some(json!({"cf_domain_id": id}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["synced"], 3);
    assert!(v["node_domains"][0]["synced_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(
        node_domain_rows(&app).await,
        vec![
            ("a.sync.example".into(), n1.clone(), "192.0.2.10".into()),
            ("b.sync.example".into(), String::new(), "192.0.2.99".into()),
            ("c.sync.example".into(), n2.clone(), "a.sync.example".into()),
        ]
    );

    // 列表、按域名过滤、单条
    let (_, v) = app.get("/v1/node-domains").await;
    assert_eq!(v["node_domains"].as_array().unwrap().len(), 3);
    assert_eq!(app.get(&format!("/v1/node-domains?cf_domain_id={id}")).await.1["node_domains"].as_array().unwrap().len(), 3);
    assert_eq!(app.get("/v1/node-domains?cf_domain_id=other").await.1["node_domains"], json!([]));
    let b = v["node_domains"][1].clone();
    let bid = b["id"].as_str().unwrap();
    assert_eq!(app.get(&format!("/v1/node-domains/{bid}")).await.1["fqdn"], "b.sync.example");

    // 改分配
    let (s, v) = app.call(Method::PUT, &format!("/v1/node-domains/{bid}"), Some(json!({"node_id": n2}))).await;
    assert_eq!((s, v["node_id"].as_str()), (StatusCode::OK, Some(n2.as_str())));
    let (s, v) = app.call(Method::PUT, &format!("/v1/node-domains/{bid}"), Some(json!({"node_id": "ghost"}))).await;
    assert_eq!((s, err(&v)), (StatusCode::BAD_REQUEST, "node not found"));
    let (s, v) = app.call(Method::PUT, "/v1/node-domains/nope", Some(json!({"node_id": ""}))).await;
    assert_eq!((s, err(&v)), (StatusCode::NOT_FOUND, "not found"));

    // 指定节点同步：全部分给它
    let (_, v) = app.call(Method::POST, "/v1/node-domains/sync", Some(json!({"cf_domain_id": id, "node_id": n2}))).await;
    assert!(v["node_domains"].as_array().unwrap().iter().all(|d| d["node_id"] == n2.as_str()));

    let (s, v) = app.call(Method::DELETE, &format!("/v1/node-domains/{bid}"), None).await;
    assert_eq!((s, v), (StatusCode::OK, json!({"deleted": true})));
    let (s, v) = app.call(Method::DELETE, &format!("/v1/node-domains/{bid}"), None).await;
    assert_eq!((s, err(&v)), (StatusCode::NOT_FOUND, "not found"));
    assert_eq!(app.get(&format!("/v1/node-domains/{bid}")).await.0, StatusCode::NOT_FOUND);
}
