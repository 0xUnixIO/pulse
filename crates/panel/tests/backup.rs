mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use chrono::{DateTime, TimeDelta, Utc};
use common::TestApp;
use parking_lot::Mutex;
use pulse_panel::backup::s3::{Request, Signer, sha256_hex};
use serde_json::json;

const SECRET: &str = "r2-secret-value";

/// 对象 id（`桶/名字`）→ 内容和修改时间。
type Store = BTreeMap<String, (Bytes, DateTime<Utc>)>;

/// 假的 R2：按 SigV4 重新算签名核对（确认签的就是实际发出的主机、路径、参数），对象存在内存里。
#[derive(Clone, Default)]
struct FakeR2 {
    objects: Arc<Mutex<Store>>,
    fail: Arc<Mutex<bool>>,
}

impl FakeR2 {
    async fn start() -> (Self, String) {
        let fake = Self::default();
        let app = Router::new().route("/{bucket}", get(list)).route("/{bucket}/{key}", get(object).put(object).delete(object)).with_state(fake.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (fake, format!("http://{addr}"))
    }

    fn keys(&self) -> Vec<String> {
        self.objects.lock().keys().cloned().collect()
    }
}

fn verify(method: &Method, path: &str, query: &str, headers: &HeaderMap, body: &[u8]) -> bool {
    let h = |n: &str| headers.get(n).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let auth = h("authorization");
    let Some(signed) = auth.split("SignedHeaders=").nth(1).and_then(|s| s.split(',').next()) else { return false };
    if h("x-amz-content-sha256") != sha256_hex(body) {
        return false;
    }
    let names: Vec<&str> = signed.split(';').filter(|n| *n != "host").collect();
    let values: Vec<String> = names.iter().map(|n| h(n)).collect();
    let pairs: Vec<(&str, &str)> = names.iter().copied().zip(values.iter().map(String::as_str)).collect();
    let decoded: Vec<(String, String)> = query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (decode(k), decode(v))
        })
        .collect();
    let q: Vec<(&str, &str)> = decoded.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let t = DateTime::parse_from_str(&format!("{}+0000", h("x-amz-date")), "%Y%m%dT%H%M%SZ%z").unwrap().with_timezone(&Utc);
    let signer = Signer { access_key_id: "AK", secret_key: SECRET, region: "auto", service: "s3" };
    let host = h("host");
    let expect = signer.authorization(&Request { method: method.as_str(), host: &host, path, query: &q, headers: &pairs, payload_hash: &sha256_hex(body) }, t);
    expect == auth
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

async fn object(State(f): State<FakeR2>, method: Method, Path((bucket, key)): Path<(String, String)>, headers: HeaderMap, body: Bytes) -> Response {
    if *f.fail.lock() || !verify(&method, &format!("/{bucket}/{key}"), "", &headers, &body) {
        return (StatusCode::FORBIDDEN, "<Error><Code>SignatureDoesNotMatch</Code></Error>").into_response();
    }
    let id = format!("{bucket}/{key}");
    let mut objects = f.objects.lock();
    match method {
        Method::PUT => {
            objects.insert(id, (body, Utc::now()));
            StatusCode::OK.into_response()
        }
        Method::DELETE => {
            objects.remove(&id);
            StatusCode::NO_CONTENT.into_response()
        }
        _ => match objects.get(&id) {
            Some((data, _)) => data.clone().into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        },
    }
}

async fn list(State(f): State<FakeR2>, Path(bucket): Path<String>, RawQuery(q): RawQuery, headers: HeaderMap) -> Response {
    let q = q.unwrap_or_default();
    if !verify(&Method::GET, &format!("/{bucket}"), &q, &headers, b"") || !q.contains("list-type=2") {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut xml = String::from("<ListBucketResult><IsTruncated>false</IsTruncated>");
    for (id, (data, at)) in f.objects.lock().iter() {
        if let Some(key) = id.strip_prefix(&format!("{bucket}/")).filter(|k| k.starts_with("pulse_backup_")) {
            let at = at.format("%Y-%m-%dT%H:%M:%S%.3fZ");
            xml.push_str(&format!("<Contents><Key>{key}</Key><LastModified>{at}</LastModified><Size>{}</Size></Contents>", data.len()));
        }
    }
    xml.push_str("</ListBucketResult>");
    xml.into_response()
}

async fn configured(app: &TestApp, endpoint: &str) {
    let body = json!({"account_id": "acc123", "access_key_id": "AK", "secret_key": SECRET, "bucket_name": "bk", "interval_hours": "24", "keep_count": ""});
    assert_eq!(app.call(Method::PUT, "/v1/settings/backup", Some(body)).await.0, StatusCode::OK);
    pulse_panel::model::settings::set(&app.db.pool, "backup_r2_endpoint", endpoint).await.unwrap();
}

async fn exec(app: &TestApp, sql: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string())).execute(&app.db.pool).await.unwrap();
}

async fn scalar(app: &TestApp, sql: &str) -> String {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string())).fetch_one(&app.db.pool).await.unwrap()
}

#[tokio::test]
async fn settings_never_return_the_secret() {
    let app = TestApp::new().await;
    assert_eq!(app.get("/v1/settings/backup").await.0, StatusCode::UNAUTHORIZED);
    let app = app.admin().await;
    let (s, v) = app.get("/v1/settings/backup").await;
    assert_eq!((s, &v["account_id"], &v["last_at"]), (StatusCode::OK, &json!(""), &json!("")));

    let body = json!({"account_id": "acc123", "access_key_id": "AK", "secret_key": SECRET, "bucket_name": "bk", "interval_hours": "6", "keep_count": "3"});
    assert_eq!(app.call(Method::PUT, "/v1/settings/backup", Some(body)).await.1, json!({"saved": true}));
    let v = app.get("/v1/settings/backup").await.1;
    assert_eq!(v, json!({"account_id": "acc123", "access_key_id": "AK", "bucket_name": "bk", "interval_hours": "6", "last_at": "", "keep_count": "3"}));
    assert!(!v.to_string().contains(SECRET));

    // 不带 secret_key 时保留原值
    let body = json!({"account_id": "acc123", "access_key_id": "AK2", "bucket_name": "bk", "interval_hours": "", "keep_count": ""});
    app.call(Method::PUT, "/v1/settings/backup", Some(body)).await;
    assert_eq!(pulse_panel::model::settings::get_or_empty(&app.db.pool, "backup_cf_secret_key").await.unwrap(), SECRET);

    for (field, value) in [("account_id", "evil.com/x?"), ("bucket_name", "a/b"), ("interval_hours", "abc"), ("keep_count", "-1")] {
        let mut body = json!({"account_id": "acc", "bucket_name": "bk"});
        body[field] = json!(value);
        let (s, v) = app.call(Method::PUT, "/v1/settings/backup", Some(body)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{field}: {v}");
    }
}

#[tokio::test]
async fn not_configured_and_bad_input() {
    let app = TestApp::new().await.admin().await;
    for (m, p, body) in [
        (Method::POST, "/v1/settings/backup/run", json!({})),
        (Method::GET, "/v1/settings/backup/list", json!(null)),
        (Method::POST, "/v1/settings/backup/restore", json!({"key": "pulse_backup_1.zip"})),
    ] {
        let (s, v) = app.call(m, p, Some(body)).await;
        assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("R2 未配置")), "{p}");
    }
    for body in [json!({}), json!({"key": ""})] {
        let (s, v) = app.call(Method::POST, "/v1/settings/backup/restore", Some(body)).await;
        assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("缺少 key 参数")));
    }
    let (s, _) = app.raw(Method::POST, "/v1/settings/backup/restore", Some(b"nope".to_vec()), "application/json").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = app.call(Method::POST, "/v1/settings/backup/restore", Some(json!({"key": "../etc/passwd"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn backup_list_and_restore_roundtrip() {
    let app = TestApp::new().await.admin().await;
    let (fake, endpoint) = FakeR2::start().await;
    configured(&app, &endpoint).await;
    exec(
        &app,
        "INSERT INTO users (id, username, note) VALUES ('u1', 'alice', 'line1\nline2, \"quoted\"'), ('u2', 'bob', NULL);
         INSERT INTO sub_access_logs (user_id, ip) VALUES ('u1', '1.1.1.1'), ('u1', '2.2.2.2');
         INSERT INTO access_logs (node_id, username, source_ip, destination) VALUES ('n1', 'alice', 'x', 'y');",
    )
    .await;

    let (s, v) = app.call(Method::POST, "/v1/settings/backup/run", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["last_at"].as_str().unwrap().ends_with('Z'));
    let keys = fake.keys();
    assert_eq!(keys.len(), 1);
    assert!(keys[0].starts_with("bk/pulse_backup_") && keys[0].ends_with(".zip"));

    // 包里有业务表，没有会话、审计日志、迁移记录
    let data = fake.objects.lock().values().next().unwrap().0.clone();
    let ar = pulse_panel::backup::zip::Archive::parse(&data).unwrap();
    let names: Vec<&str> = ar.entries().iter().map(|e| e.name.as_str()).collect();
    assert!(names.contains(&"users.csv") && names.contains(&"settings.csv") && names.contains(&"sub_access_logs.csv"));
    for skipped in ["sessions.csv", "access_logs.csv", "schema_migrations.csv", "portal_sessions.csv", "enroll_tokens.csv"] {
        assert!(!names.contains(&skipped), "{skipped}");
    }

    let (s, v) = app.get("/v1/settings/backup/list").await;
    assert_eq!(s, StatusCode::OK);
    let key = keys[0].strip_prefix("bk/").unwrap();
    assert_eq!(v["backups"][0]["key"], key);
    assert_eq!(v["backups"][0]["size"], data.len());
    assert!(v["backups"][0]["last_modified"].as_str().unwrap().ends_with('Z'));

    // 改数据后还原
    exec(&app, "DELETE FROM users WHERE id = 'u2'; UPDATE users SET note = 'changed' WHERE id = 'u1'; INSERT INTO users (id, username) VALUES ('u3', 'carol'); DELETE FROM sub_access_logs;").await;
    let changes = app.state.subscribe_changes();
    let (s, v) = app.call(Method::POST, "/v1/settings/backup/restore", Some(json!({"key": key}))).await;
    assert_eq!((s, v), (StatusCode::OK, json!({"ok": true})));
    assert!(changes.has_changed().unwrap());
    assert_eq!(scalar(&app, "SELECT string_agg(username, ',' ORDER BY id) FROM users WHERE id LIKE 'u%'").await, "alice,bob");
    assert_eq!(scalar(&app, "SELECT note FROM users WHERE id = 'u1'").await, "line1\nline2, \"quoted\"");
    assert_eq!(scalar(&app, "SELECT COALESCE(note, 'NULL') FROM users WHERE id = 'u2'").await, "NULL");
    // 会话不在备份里：管理员仍然登录着；审计日志没被清空
    assert_eq!(app.get("/v1/settings/backup").await.0, StatusCode::OK);
    assert_eq!(scalar(&app, "SELECT COUNT(*)::text FROM access_logs").await, "1");
    // 自增序列接在还原的最大 id 之后，新写入不冲突
    exec(&app, "INSERT INTO sub_access_logs (user_id, ip) VALUES ('u1', '3.3.3.3')").await;
    assert_eq!(scalar(&app, "SELECT COUNT(DISTINCT id)::text FROM sub_access_logs").await, "3");
}

#[tokio::test]
async fn restore_failure_rolls_back() {
    let app = TestApp::new().await.admin().await;
    let (fake, endpoint) = FakeR2::start().await;
    configured(&app, &endpoint).await;
    exec(&app, "INSERT INTO users (id, username) VALUES ('u1', 'alice')").await;

    // 第一张表正常，第二张表的列在当前库里不存在：整体回滚
    let mut w = pulse_panel::backup::zip::Writer::new(Utc::now());
    let mut e = pulse_panel::backup::zip::Writer::entry("users.csv");
    e.write(b"id,username\nz1,zed\n").unwrap();
    w.add(e).unwrap();
    let mut e = pulse_panel::backup::zip::Writer::entry("settings.csv");
    e.write(b"key,value,dropped_column\nk,v,x\n").unwrap();
    w.add(e).unwrap();
    fake.objects.lock().insert("bk/pulse_backup_bad.zip".into(), (w.finish().unwrap().into(), Utc::now()));
    fake.objects.lock().insert("bk/pulse_backup_junk.zip".into(), (Bytes::from_static(b"not a zip"), Utc::now()));

    let (s, v) = app.call(Method::POST, "/v1/settings/backup/restore", Some(json!({"key": "pulse_backup_bad.zip"}))).await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(v["error"].as_str().unwrap().contains("dropped_column"), "{v}");
    assert_eq!(scalar(&app, "SELECT string_agg(username, ',') FROM users WHERE id LIKE 'u%' OR id LIKE 'z%'").await, "alice");
    let (s, _) = app.call(Method::POST, "/v1/settings/backup/restore", Some(json!({"key": "pulse_backup_junk.zip"}))).await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
    let (s, _) = app.call(Method::POST, "/v1/settings/backup/restore", Some(json!({"key": "pulse_backup_missing.zip"}))).await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn prune_keeps_newest_and_errors_hide_secret() {
    let app = TestApp::new().await.admin().await;
    let (fake, endpoint) = FakeR2::start().await;
    configured(&app, &endpoint).await;
    pulse_panel::model::settings::set(&app.db.pool, "backup_keep_count", "2").await.unwrap();
    {
        let mut o = fake.objects.lock();
        for (i, name) in ["pulse_backup_old1.zip", "pulse_backup_old2.zip", "pulse_backup_old3.zip"].iter().enumerate() {
            o.insert(format!("bk/{name}"), (Bytes::from_static(b"x"), Utc::now() - TimeDelta::days(10 - i as i64)));
        }
        o.insert("bk/unrelated.txt".into(), (Bytes::from_static(b"x"), Utc::now() - TimeDelta::days(30)));
    }
    let (s, _) = app.call(Method::POST, "/v1/settings/backup/run", None).await;
    assert_eq!(s, StatusCode::OK);
    let keys = fake.keys();
    assert_eq!(keys.len(), 3, "{keys:?}");
    assert!(keys.contains(&"bk/pulse_backup_old3.zip".to_string()) && keys.contains(&"bk/unrelated.txt".to_string()));
    // 列表新的在前
    let v = app.get("/v1/settings/backup/list").await.1;
    assert_eq!(v["backups"][1]["key"], "pulse_backup_old3.zip");

    *fake.fail.lock() = true;
    let (s, v) = app.call(Method::POST, "/v1/settings/backup/run", None).await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
    let msg = v["error"].as_str().unwrap();
    assert!(msg.contains("403") && !msg.contains(SECRET), "{msg}");

    // 非 https 的自定义地址不接受
    pulse_panel::model::settings::set(&app.db.pool, "backup_r2_endpoint", "http://example.com").await.unwrap();
    *fake.fail.lock() = false;
    let (s, v) = app.call(Method::POST, "/v1/settings/backup/run", None).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::INTERNAL_SERVER_ERROR, Some("R2 地址必须是 https")));
}
