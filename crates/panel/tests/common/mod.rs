//! 面板测试的公共部分：每个测试建一个独立的空库，跑完删掉，测试之间互不影响，可以并行。
//! 库地址取 `PULSE_TEST_DATABASE_URL`（缺省本机 Docker 里的 postgres:16，见 crates/panel/README）。

#![allow(dead_code)]

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use pulse_panel::config::Config;
use pulse_panel::state::AppState;
use serde_json::Value;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;

const DEFAULT_URL: &str = "postgres://postgres:pulse@127.0.0.1:55433/postgres";

pub struct TestDb {
    pub pool: PgPool,
    pub url: String,
    name: String,
    admin_url: String,
}

impl TestDb {
    pub async fn new() -> Self {
        let admin_url = std::env::var("PULSE_TEST_DATABASE_URL").unwrap_or_else(|_| DEFAULT_URL.into());
        let name = format!("pulse_test_{}", pulse_panel::ids::next());
        let admin = PgPoolOptions::new().max_connections(1).connect(&admin_url).await.expect("连不上测试用的 Postgres");
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}"))).execute(&admin).await.unwrap();
        admin.close().await;
        let (base, _) = admin_url.rsplit_once('/').unwrap();
        let url = format!("{base}/{name}");
        let pool = PgPoolOptions::new().max_connections(4).connect(&url).await.unwrap();
        pulse_panel::db::migrate(&pool).await.unwrap();
        Self { pool, url, name, admin_url }
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        let (admin_url, name) = (self.admin_url.clone(), self.name.clone());
        // 测试的运行时此刻被占着，单独起一个线程删库；FORCE 会断开池里剩下的连接。
        let _ = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            // 限时：库连不上或被锁住时只留下一个测试库，不让整轮测试卡死
            let drop = async {
                match PgPoolOptions::new().max_connections(1).connect(&admin_url).await {
                    Ok(admin) => {
                        if let Err(e) = sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))).execute(&admin).await {
                            eprintln!("删测试库 {name} 失败: {e}");
                        }
                    }
                    Err(e) => eprintln!("删测试库 {name} 时连不上: {e}"),
                }
            };
            if rt.block_on(tokio::time::timeout(std::time::Duration::from_secs(30), drop)).is_err() {
                eprintln!("删测试库 {name} 超时，留给下次清理");
            }
        })
        .join();
    }
}

pub struct TestApp {
    pub db: TestDb,
    pub state: AppState,
    pub router: Router,
    pub token: Option<String>,
}

impl TestApp {
    pub async fn new() -> Self {
        let db = TestDb::new().await;
        let config = Config::from_lookup(|k| match k {
            "PULSE_DATABASE_URL" => Some(db.url.clone()),
            "PULSE_DATA_DIR" => Some(std::env::temp_dir().join(format!("pulse-panel-test-{}", pulse_panel::ids::next())).display().to_string()),
            _ => None,
        })
        .unwrap();
        let state = AppState::new(db.pool.clone(), config);
        let router = pulse_panel::http::router(state.clone());
        Self { db, state, router, token: None }
    }

    /// 建管理员并登录，之后的请求都带令牌。
    pub async fn admin(mut self) -> Self {
        let (s, _) = self.call(Method::POST, "/v1/auth/setup", Some(serde_json::json!({"username": "admin", "password": "pw-123456"}))).await;
        assert_eq!(s, StatusCode::OK);
        let (s, v) = self.call(Method::POST, "/v1/auth/login", Some(serde_json::json!({"username": "admin", "password": "pw-123456"}))).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        self.token = Some(v["token"].as_str().unwrap().to_string());
        self
    }

    pub async fn call(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (s, bytes) = self.raw(method, path, body.map(|b| b.to_string().into_bytes()), "application/json").await;
        let v = if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into())) };
        (s, v)
    }

    pub async fn raw(&self, method: Method, path: &str, body: Option<Vec<u8>>, content_type: &str) -> (StatusCode, Vec<u8>) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", content_type);
        if let Some(t) = &self.token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        let req = req.body(body.map(Body::from).unwrap_or_else(Body::empty)).unwrap();
        let resp = self.router.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes().to_vec();
        (status, bytes)
    }

    pub async fn get(&self, path: &str) -> (StatusCode, Value) {
        self.call(Method::GET, path, None).await
    }
}

/// 给用户记一笔用量：已用流量就是账本 `usage_daily` 求和，测试要让用户"用过"流量就往账本里记。
/// `billed` 是计费的（上行, 下行），`raw` 是原始的（上行, 下行）。
pub async fn record_usage(pool: &sqlx::PgPool, user_id: &str, billed: (i64, i64), raw: (i64, i64)) {
    sqlx::query(
        "INSERT INTO usage_daily (date, node_id, user_id, kind, inbound, billed_up, billed_down, up_bytes, down_bytes)
         VALUES (to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD'), 'seed', $1, 'user', '', $2, $3, $4, $5)
         ON CONFLICT (date, node_id, user_id, kind, inbound) DO UPDATE SET
            billed_up = usage_daily.billed_up + excluded.billed_up, billed_down = usage_daily.billed_down + excluded.billed_down,
            up_bytes = usage_daily.up_bytes + excluded.up_bytes, down_bytes = usage_daily.down_bytes + excluded.down_bytes",
    )
    .bind(user_id)
    .bind(billed.0)
    .bind(billed.1)
    .bind(raw.0)
    .bind(raw.1)
    .execute(pool)
    .await
    .unwrap();
}
