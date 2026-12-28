//! 商店、Stripe 回调、订阅同步。Stripe 由本地假服务代替（整个测试进程共用一个，跑在独立线程上）。

mod common;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Path, Query, RawQuery, State};
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use common::TestApp;
use http_body_util::BodyExt;
use parking_lot::Mutex;
use pulse_panel::domain::periods::{self, Purchase};
use pulse_panel::domain::users::{self, NewUser};
use pulse_panel::model::settings;
use pulse_panel::payment::stripe;
use serde_json::{Value, json};
use tower::ServiceExt;

const SECRET_KEY: &str = "sk_test_settings_key_123456";
const WHSEC: &str = "whsec_test_secret";
const GB: i64 = 1 << 30;

// ── 假 Stripe ────────────────────────────────────────────────────

#[derive(Clone, Debug)]
struct Captured {
    auth: String,
    version: String,
    idempotency: String,
    form: Vec<(String, String)>,
}

impl Captured {
    fn get(&self, k: &str) -> Option<&str> {
        self.form.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str())
    }
}

#[derive(Default)]
struct Fake {
    checkouts: Mutex<Vec<Captured>>,
}

impl Fake {
    /// 某订单的建会话请求。
    fn checkout_for(&self, order_id: &str) -> Captured {
        self.checkouts.lock().iter().find(|c| c.get("metadata[order_id]") == Some(order_id)).cloned().expect("没有这个订单的 Checkout 请求")
    }
}

fn fake() -> Arc<Fake> {
    static FAKE: OnceLock<Arc<Fake>> = OnceLock::new();
    FAKE.get_or_init(|| {
        let fake = Arc::new(Fake::default());
        let (tx, rx) = std::sync::mpsc::channel();
        let f = fake.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(async move {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                tx.send(listener.local_addr().unwrap()).unwrap();
                let app = Router::new()
                    .route("/v1/checkout/sessions", post(fake_checkout))
                    .route("/v1/prices", get(fake_prices))
                    .route("/v1/subscriptions/{id}", get(fake_subscription))
                    .with_state(f);
                axum::serve(listener, app).await.unwrap();
            });
        });
        stripe::set_api_base(format!("http://{}", rx.recv().unwrap()));
        fake
    })
    .clone()
}

fn header(h: &HeaderMap, k: &str) -> String {
    h.get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_string()
}

fn stripe_error(status: StatusCode, msg: &str) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "error": { "message": msg, "type": "invalid_request_error" } })))
}

async fn fake_checkout(State(f): State<Arc<Fake>>, h: HeaderMap, body: Bytes) -> (StatusCode, Json<Value>) {
    let uri: Uri = format!("/?{}", String::from_utf8_lossy(&body)).parse().unwrap();
    let Query(form) = Query::<Vec<(String, String)>>::try_from_uri(&uri).unwrap();
    let c = Captured { auth: header(&h, "authorization"), version: header(&h, "stripe-version"), idempotency: header(&h, "idempotency-key"), form };
    let order = c.get("metadata[order_id]").unwrap_or("").to_string();
    let price = c.get("line_items[0][price]").unwrap_or("").to_string();
    f.checkouts.lock().push(c);
    if price == "price_fail" {
        return stripe_error(StatusCode::BAD_REQUEST, "No such price: 'price_fail'");
    }
    (StatusCode::OK, Json(json!({ "id": format!("cs_{order}"), "object": "checkout.session", "url": format!("https://checkout.example/cs_{order}") })))
}

async fn fake_prices(RawQuery(q): RawQuery) -> Json<Value> {
    let q = q.unwrap_or_default();
    assert!(q.contains("active=true") && q.contains("limit=100"), "{q}");
    if q.contains("starting_after=price_2") {
        return Json(json!({ "has_more": false, "data": [
            { "id": "price_3", "nickname": "Monthly", "unit_amount": 1500, "currency": "usd", "recurring": { "interval": "month" }, "product": { "name": "Pro" } },
        ]}));
    }
    Json(json!({ "has_more": true, "data": [
        { "id": "price_1", "nickname": "Basic", "unit_amount": 500, "currency": "usd", "recurring": null, "product": { "name": "Basic" } },
        { "id": "price_2", "nickname": null, "unit_amount": null, "currency": "cny", "recurring": null, "product": "prod_x" },
    ]}))
}

/// `sub_canceled_*` 已取消，`sub_active_<秒>_*` 有效且账期到该时间，其他 404。
async fn fake_subscription(Path(id): Path<String>) -> (StatusCode, Json<Value>) {
    if id.starts_with("sub_canceled") {
        return (StatusCode::OK, Json(json!({ "id": id, "status": "canceled" })));
    }
    if let Some(rest) = id.strip_prefix("sub_active_") {
        let end: i64 = rest.split('_').next().unwrap().parse().unwrap();
        return (
            StatusCode::OK,
            Json(json!({ "id": id, "status": "active", "items": { "data": [{ "current_period_end": end - 100 }, { "current_period_end": end }] } })),
        );
    }
    stripe_error(StatusCode::NOT_FOUND, "No such subscription")
}

// ── 请求工具 ──────────────────────────────────────────────────────

/// 每次取一个新的来源 IP，免得测试之间共用限流额度。
fn new_peer() -> SocketAddr {
    static N: AtomicU32 = AtomicU32::new(1);
    SocketAddr::new(IpAddr::V4(Ipv4Addr::from(0x0a00_0000 | N.fetch_add(1, Ordering::Relaxed))), 40000)
}

async fn send(app: &TestApp, method: Method, path: &str, body: Option<String>, headers: &[(&str, &str)], peer: SocketAddr) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let mut req = req.body(body.map(Body::from).unwrap_or_else(Body::empty)).unwrap();
    req.extensions_mut().insert(ConnectInfo(peer));
    let resp = app.router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let v = serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into()));
    (status, v)
}

async fn checkout(app: &TestApp, body: Value) -> (StatusCode, Value) {
    send(app, Method::POST, "/shop/checkout", Some(body.to_string()), &[], new_peer()).await
}

async fn deliver_raw(app: &TestApp, body: &str, sig: &str) -> (StatusCode, Value) {
    send(app, Method::POST, "/webhook/stripe", Some(body.into()), &[("stripe-signature", sig)], new_peer()).await
}

/// 用回调密钥签名后投递事件，返回状态码。
async fn deliver(app: &TestApp, event: &Value) -> StatusCode {
    let body = event.to_string();
    deliver_raw(app, &body, &stripe::sign(body.as_bytes(), WHSEC, Utc::now().timestamp())).await.0
}

fn event(kind: &str, object: Value) -> Value {
    json!({ "id": format!("evt_{}", pulse_panel::ids::next()), "object": "event", "type": kind, "data": { "object": object } })
}

fn session_completed(session_id: &str, order_id: &str, subscription: Option<&str>) -> Value {
    event(
        "checkout.session.completed",
        json!({ "id": session_id, "object": "checkout.session", "payment_status": "paid", "customer": "cus_123",
                "subscription": subscription, "metadata": { "order_id": order_id } }),
    )
}

async fn shop_app() -> TestApp {
    fake();
    let app = TestApp::new().await.admin().await;
    settings::set(&app.db.pool, "stripe_live_secret_key", SECRET_KEY).await.unwrap();
    settings::set(&app.db.pool, "stripe_live_webhook_secret", WHSEC).await.unwrap();
    app
}

async fn create_plan(app: &TestApp, body: Value) -> String {
    // 上架的套餐必须有用户组，默认给一个没有线路的
    sqlx::query("INSERT INTO user_groups (id, name, inbound_ids) VALUES ('g0', 'default', '') ON CONFLICT DO NOTHING").execute(&app.db.pool).await.unwrap();
    let mut plan = json!({ "name": "Basic", "type": "one_time", "price_cents": 500, "currency": "usd", "stripe_price_id": "price_basic",
        "traffic_limit": 100 * GB, "duration_days": 30, "user_group_ids": "g0",
        "sort_order": 0, "enabled": true, "stock_limit": -1 });
    for (k, v) in body.as_object().unwrap() {
        plan[k] = v.clone();
    }
    let (s, v) = app.call(Method::POST, "/v1/plans", Some(plan)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    v["id"].as_str().unwrap().to_string()
}

#[derive(Debug, sqlx::FromRow)]
struct OrderRow {
    user_id: String,
    email: String,
    status: String,
    amount_cents: i64,
    quantity: i32,
    stripe_session_id: String,
    stripe_customer_id: String,
    stripe_subscription_id: String,
    paid_at: Option<String>,
    last_invoice_id: String,
}

async fn order(db: &sqlx::PgPool, id: &str) -> OrderRow {
    sqlx::query_as(
        "SELECT user_id, email, status, amount_cents, quantity, stripe_session_id, stripe_customer_id, stripe_subscription_id, paid_at, last_invoice_id
         FROM orders WHERE id = $1",
    )
    .bind(id)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn only_order_id(db: &sqlx::PgPool, plan_id: &str) -> String {
    sqlx::query_scalar("SELECT id FROM orders WHERE plan_id = $1 ORDER BY created_at DESC LIMIT 1").bind(plan_id).fetch_one(db).await.unwrap()
}

async fn user(db: &sqlx::PgPool, id: &str) -> pulse_panel::model::User {
    pulse_panel::model::User::get(db, id).await.unwrap().unwrap()
}

async fn count(db: &sqlx::PgPool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(db).await.unwrap()
}

/// 建一个用过流量、有按天明细的老用户。
async fn existing_user(db: &sqlx::PgPool, name: &str, limit: i64, upload: i64, download: i64, expire_at: DateTime<Utc>) -> pulse_panel::model::User {
    let u = users::create(db, NewUser { username: name.into(), traffic_limit: limit, expire_at: Some(expire_at), ..Default::default() }).await.unwrap();
    sqlx::query("UPDATE users SET status = 'limited' WHERE id = $1").bind(&u.id).execute(db).await.unwrap();
    sqlx::query("INSERT INTO usage_daily (user_id, node_id, date, kind, billed_up, billed_down) VALUES ($1, 'n1', '2026-12-01', 'user', $2, $3)")
        .bind(&u.id)
        .bind(upload)
        .bind(download)
        .execute(db)
        .await
        .unwrap();
    user(db, &u.id).await
}

fn close(a: DateTime<Utc>, b: DateTime<Utc>) -> bool {
    (a - b).num_seconds().abs() <= 5
}

// ── 测试 ──────────────────────────────────────────────────────────

#[tokio::test]
async fn new_user_checkout_then_webhook_provisions_exactly_once() {
    let app = shop_app().await;
    let db = &app.db.pool;
    // 带一个入站的用户组：开通后应拿到该入站的授权
    sqlx::query("INSERT INTO nodes (id, name) VALUES ('n1', 'node-1')").execute(db).await.unwrap();
    sqlx::query("INSERT INTO inbounds (id, node_id, protocol, tag, port, method) VALUES ('ib1', 'n1', 'shadowsocks', 'ss', 8388, '2022-blake3-aes-128-gcm')")
        .execute(db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO user_groups (id, name, inbound_ids) VALUES ('g1', 'vip', 'ib1')").execute(db).await.unwrap();
    settings::set(db, "shop_base_url", "https://shop.example/").await.unwrap();
    let plan_id = create_plan(&app, json!({ "user_group_ids": "g1, missing", "stock_limit": 10 })).await;

    let (s, v) = checkout(&app, json!({ "plan_id": plan_id, "quantity": 2 })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let order_id = only_order_id(db, &plan_id).await;
    assert_eq!(v["url"], format!("https://checkout.example/cs_{order_id}"));
    let o = order(db, &order_id).await;
    assert_eq!((o.status.as_str(), o.amount_cents, o.quantity, o.user_id.as_str()), ("pending", 1000, 2, ""));
    assert_eq!(o.stripe_session_id, format!("cs_{order_id}"));

    // 发给 Stripe 的表单
    let c = fake().checkout_for(&order_id);
    assert_eq!(c.auth, format!("Bearer {SECRET_KEY}"));
    assert_eq!(c.version, "2025-10-29.clover");
    assert_eq!(c.idempotency, format!("checkout-{order_id}"));
    assert_eq!(c.get("mode"), Some("payment"));
    assert_eq!(c.get("line_items[0][price]"), Some("price_basic"));
    assert_eq!(c.get("line_items[0][quantity]"), Some("2"));
    // 下单时就定好新用户名：占位邮箱和 metadata 都带上它，付款页不让用户填邮箱
    let email = c.get("customer_email").unwrap().to_string();
    let planned = pulse_panel::payment::placeholder_username(&email).unwrap().to_string();
    assert!(planned.starts_with("user-"), "{email}");
    assert_eq!(o.email, email);
    assert_eq!(c.get("metadata[username]"), Some(planned.as_str()));
    assert_eq!(c.get("metadata[plan_id]"), Some(plan_id.as_str()));
    assert_eq!(c.get("metadata[quantity]"), Some("2"));
    assert_eq!(c.get("metadata[user_id]"), None);
    assert_eq!(c.get("success_url"), Some("https://shop.example/shop/success?session_id={CHECKOUT_SESSION_ID}"));
    assert_eq!(c.get("cancel_url"), Some("https://shop.example/shop"));

    // 付款前查订单：只有状态
    let session = format!("cs_{order_id}");
    let (s, v) = app.get(&format!("/v1/shop/order-info?session_id={session}")).await;
    assert_eq!((s, v.clone()), (StatusCode::OK, json!({ "status": "pending" })));

    let ev = session_completed(&session, &order_id, None);
    assert_eq!(deliver(&app, &ev).await, StatusCode::OK);
    let o = order(db, &order_id).await;
    assert_eq!((o.status.as_str(), o.stripe_customer_id.as_str()), ("paid", "cus_123"));
    let paid_at = o.paid_at.clone().unwrap();
    let u = user(db, &o.user_id).await;
    // 开户用的是下单时定好的用户名；占位邮箱不记到用户上
    assert_eq!((u.username.as_str(), u.email.as_str()), (planned.as_str(), ""));
    assert_eq!((u.traffic_limit, u.plan_traffic_limit), (100 * GB, 100 * GB));
    // 第二份排队，开始时才发流量
    assert_eq!((u.queued_periods, u.queued_days, u.queued_bytes), (1, 30, 100 * GB));
    // 两份 30 天：从付款时起 60 天
    assert_eq!(u.expire_at, Some(pulse_panel::time::parse(&paid_at).unwrap() + Duration::days(60)));
    assert_eq!((u.status.as_str(), u.data_limit_reset_strategy.as_str(), u.current_plan_id.as_str()), ("active", "no_reset", plan_id.as_str()));
    assert_eq!(u.stripe_customer_id, "cus_123");
    assert!(!u.secret.is_empty() && !u.sub_token.is_empty());
    assert_eq!(count(db, "SELECT COUNT(*) FROM user_group_members WHERE group_id = 'g1'").await, 1);
    let grants: Vec<(String, String)> =
        sqlx::query_as("SELECT inbound_id, group_id FROM user_inbounds WHERE user_id = $1").bind(&u.id).fetch_all(db).await.unwrap();
    assert_eq!(grants, vec![("ib1".to_string(), "g1".to_string())]);
    assert_eq!(count(db, "SELECT stock_sold FROM plans").await, 2);

    // 付款后查订单：给出订阅链接
    let (_, v) = app.get(&format!("/v1/shop/order-info?session_id={session}")).await;
    assert_eq!(v["sub_url"], format!("https://shop.example/sub/{}", u.sub_token));
    assert_eq!(v["portal_url"], format!("https://shop.example/user/{}", u.sub_token));

    // 重投同一事件：什么都不变
    assert_eq!(deliver(&app, &ev).await, StatusCode::OK);
    assert_eq!(count(db, "SELECT COUNT(*) FROM users WHERE NOT is_admin").await, 1);
    assert_eq!(count(db, "SELECT stock_sold FROM plans").await, 2);
    assert_eq!(order(db, &order_id).await.paid_at, Some(paid_at));
    assert_eq!(user(db, &u.id).await, u);

    // 15 分钟后不再给出订阅链接
    sqlx::query("UPDATE orders SET paid_at = $2 WHERE id = $1")
        .bind(&order_id)
        .bind(pulse_panel::time::format(Utc::now() - Duration::minutes(16)))
        .execute(db)
        .await
        .unwrap();
    let (_, v) = app.get(&format!("/v1/shop/order-info?session_id={session}")).await;
    assert_eq!(v, json!({ "status": "paid" }));
    assert_eq!(app.get("/v1/shop/order-info?session_id=cs_nope").await.1["error"], "order not found");
    assert_eq!(app.get("/v1/shop/order-info").await.1["error"], "session_id required");
}

#[tokio::test]
async fn concurrent_deliveries_and_username_clash_fulfil_once() {
    let app = shop_app().await;
    let db = &app.db.pool;
    let plan_id = create_plan(&app, json!({})).await;
    let (s, _) = checkout(&app, json!({ "plan_id": plan_id })).await;
    assert_eq!(s, StatusCode::OK);
    let order_id = only_order_id(db, &plan_id).await;
    // 付款前有人占了下单时定好的用户名：开户时加后缀
    let planned = pulse_panel::payment::placeholder_username(&order(db, &order_id).await.email).unwrap().to_string();
    users::create(db, NewUser { username: planned.clone(), ..Default::default() }).await.unwrap();
    // 会话 id 没写进订单时，按 metadata 里的订单 id 找
    sqlx::query("UPDATE orders SET stripe_session_id = '' WHERE id = $1").bind(&order_id).execute(db).await.unwrap();
    let ev = session_completed("cs_other", &order_id, None);
    let (a, b, c) = tokio::join!(deliver(&app, &ev), deliver(&app, &ev), deliver(&app, &ev));
    assert_eq!((a, b, c), (StatusCode::OK, StatusCode::OK, StatusCode::OK));
    let names: Vec<String> = sqlx::query_scalar("SELECT username FROM users WHERE NOT is_admin AND username <> $1").bind(&planned).fetch_all(db).await.unwrap();
    assert_eq!(names.len(), 1);
    assert!(names[0].starts_with(&format!("{planned}-")), "{names:?}");
    assert_eq!(count(db, "SELECT stock_sold FROM plans").await, 1);
    let o = order(db, &order_id).await;
    assert_eq!((o.status.as_str(), o.stripe_session_id.as_str()), ("paid", "cs_other"));
}

#[tokio::test]
async fn renewal_of_active_user_queues_a_period_and_extends_from_old_expiry() {
    let app = shop_app().await;
    let db = &app.db.pool;
    let old_expire = pulse_panel::time::parse(&pulse_panel::time::format(Utc::now() + Duration::days(10))).unwrap();
    let u = existing_user(db, "alice", 100 * GB, 30 * GB, 10 * GB, old_expire).await;
    sqlx::query("INSERT INTO user_groups (id, name, inbound_ids) VALUES ('g2', 'g2', '')").execute(db).await.unwrap();
    let plan_id = create_plan(&app, json!({ "traffic_limit": 50 * GB, "duration_days": 30, "user_group_ids": "g2" })).await;

    // 粘贴整条订阅链接也行
    let link = format!("https://panel.example/sub/{}?x=1", u.sub_token);
    let (s, v) = checkout(&app, json!({ "plan_id": plan_id, "sub_token": link })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let order_id = only_order_id(db, &plan_id).await;
    let o = order(db, &order_id).await;
    // 老用户没存过邮箱：用他的用户名做占位邮箱，Stripe 后台能看出是谁
    assert_eq!((o.user_id.as_str(), o.email.as_str()), (u.id.as_str(), "alice@noreply.local"));
    let c = fake().checkout_for(&order_id);
    assert_eq!(c.get("metadata[user_id]"), Some(u.id.as_str()));
    assert_eq!(c.get("metadata[username]"), Some("alice"));
    assert_eq!(c.get("customer_email"), Some("alice@noreply.local"));
    // 测试里没有 Host 头：按 localhost 推断
    assert_eq!(c.get("cancel_url"), Some("http://localhost/shop"));

    let ev = session_completed(&format!("cs_{order_id}"), &order_id, None);
    assert_eq!(deliver(&app, &ev).await, StatusCode::OK);
    let r = user(db, &u.id).await;
    assert_eq!((r.username.as_str(), r.email.as_str()), ("alice", ""));
    // 当期还能用：额度和用量不动，新的一期排队
    assert_eq!((r.traffic_limit, r.used_bytes), (100 * GB, 40 * GB));
    assert_eq!((r.queued_periods, r.queued_days, r.queued_bytes), (1, 30, 50 * GB));
    assert_eq!(r.expire_at, Some(old_expire + Duration::days(30)));
    assert_eq!((r.status.as_str(), r.data_limit_reset_strategy.as_str(), r.current_plan_id.as_str()), ("active", "no_reset", plan_id.as_str()));
    assert_eq!(count(db, "SELECT COUNT(*) FROM user_group_members WHERE group_id = 'g2'").await, 1);
    assert_eq!(count(db, "SELECT COUNT(*) FROM users WHERE NOT is_admin").await, 1);

    // 重投：不再续一次
    assert_eq!(deliver(&app, &ev).await, StatusCode::OK);
    assert_eq!(user(db, &u.id).await, r);

    // 原来的当期结束：开始新的一期，剩余 60 GB 加上 50 GB，到期时间不变
    assert!(!periods::start_due(db, &u.id, old_expire - Duration::seconds(1)).await.unwrap());
    assert!(periods::start_due(db, &u.id, old_expire).await.unwrap());
    let r = user(db, &u.id).await;
    assert_eq!((r.traffic_limit, r.plan_traffic_limit, r.used_bytes, r.queued_periods), (110 * GB, 50 * GB, 0, 0));
    assert_eq!(r.expire_at, Some(old_expire + Duration::days(30)));
    assert_eq!(count(db, "SELECT COUNT(*) FROM usage_daily").await, 0);
    // 没有排队的了，到期就停
    assert!(!periods::start_due(db, &u.id, old_expire + Duration::days(31)).await.unwrap());
}

#[tokio::test]
async fn renewal_of_expired_over_limit_user_restarts_from_now() {
    let app = shop_app().await;
    let db = &app.db.pool;
    let u = existing_user(db, "bob", 100 * GB, 120 * GB, 30 * GB, Utc::now() - Duration::days(5)).await;
    let plan_id = create_plan(&app, json!({ "traffic_limit": 50 * GB, "duration_days": 30 })).await;
    let (s, _) = checkout(&app, json!({ "plan_id": plan_id, "sub_token": u.sub_token, "quantity": 2 })).await;
    assert_eq!(s, StatusCode::OK);
    let order_id = only_order_id(db, &plan_id).await;
    assert_eq!(deliver(&app, &session_completed(&format!("cs_{order_id}"), &order_id, None)).await, StatusCode::OK);
    let r = user(db, &u.id).await;
    // 马上开始第一期，第二期排队；超用的部分不倒扣
    assert_eq!((r.traffic_limit, r.plan_traffic_limit, r.used_bytes), (50 * GB, 50 * GB, 0));
    assert_eq!((r.queued_periods, r.queued_bytes), (1, 50 * GB));
    assert!(close(r.expire_at.unwrap(), Utc::now() + Duration::days(60)));
    assert!(close(r.last_traffic_reset_at.unwrap(), Utc::now()));
    assert_eq!(r.status, "active");

    // 不限流量的套餐：额度变成不限
    let unlimited = create_plan(&app, json!({ "name": "Unlimited", "traffic_limit": 0, "duration_days": 0 })).await;
    let (s, _) = checkout(&app, json!({ "plan_id": unlimited, "sub_token": u.sub_token })).await;
    assert_eq!(s, StatusCode::OK);
    let order_id = only_order_id(db, &unlimited).await;
    assert_eq!(deliver(&app, &session_completed(&format!("cs_{order_id}"), &order_id, None)).await, StatusCode::OK);
    let r2 = user(db, &u.id).await;
    // 0 天的套餐（商店里显示“永久”）续完不限期
    assert_eq!((r2.traffic_limit, r2.plan_traffic_limit, r2.expire_at), (0, 0, None));
}

#[tokio::test]
async fn checkout_validation() {
    fake();
    // 没配密钥
    let bare = TestApp::new().await;
    let (s, v) = checkout(&bare, json!({ "plan_id": "x" })).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("payment not configured")));

    let app = shop_app().await;
    let db = &app.db.pool;
    let plan = create_plan(&app, json!({})).await;
    let disabled = create_plan(&app, json!({ "enabled": false })).await;
    let no_price = create_plan(&app, json!({ "stripe_price_id": "" })).await;
    let limited = create_plan(&app, json!({ "stock_limit": 3 })).await;
    sqlx::query("UPDATE plans SET stock_sold = 2 WHERE id = $1").bind(&limited).execute(db).await.unwrap();
    let sold_out = create_plan(&app, json!({ "stock_limit": 1 })).await;
    sqlx::query("UPDATE plans SET stock_sold = 1 WHERE id = $1").bind(&sold_out).execute(db).await.unwrap();
    let failing = create_plan(&app, json!({ "stripe_price_id": "price_fail" })).await;
    let huge = create_plan(&app, json!({ "duration_days": 100_000 })).await;
    let pricey = create_plan(&app, json!({ "price_cents": 2_000_000_000 })).await;

    let cases = [
        (json!("nope"), StatusCode::BAD_REQUEST, "invalid json"),
        (json!({}), StatusCode::BAD_REQUEST, "plan_id is required"),
        (json!({ "plan_id": plan, "quantity": 0 }), StatusCode::BAD_REQUEST, "quantity must be between 1 and 99"),
        (json!({ "plan_id": plan, "quantity": 100 }), StatusCode::BAD_REQUEST, "quantity must be between 1 and 99"),
        (json!({ "plan_id": "missing" }), StatusCode::NOT_FOUND, "plan not found"),
        (json!({ "plan_id": disabled }), StatusCode::BAD_REQUEST, "plan is not available"),
        (json!({ "plan_id": sold_out }), StatusCode::CONFLICT, "该套餐库存已售罄"),
        (json!({ "plan_id": limited, "quantity": 2 }), StatusCode::CONFLICT, "库存不足，当前仅剩 1 份"),
        (json!({ "plan_id": no_price }), StatusCode::BAD_REQUEST, "plan has no Stripe price configured"),
        (json!({ "plan_id": huge, "quantity": 2 }), StatusCode::BAD_REQUEST, "duration is too large for quantity 2"),
        (json!({ "plan_id": pricey, "quantity": 2 }), StatusCode::BAD_REQUEST, "order amount is out of range"),
        // 填了订阅链接但找不到用户：报错，不另开新号
        (json!({ "plan_id": plan, "sub_token": "https://x/sub/nobody" }), StatusCode::FORBIDDEN, "订阅链接无效，未找到对应用户"),
    ];
    for (body, status, msg) in cases {
        let (s, v) = checkout(&app, body.clone()).await;
        assert_eq!((s, v["error"].as_str()), (status, Some(msg)), "{body}");
    }
    assert_eq!(count(db, "SELECT COUNT(*) FROM orders").await, 0);

    // Stripe 报错：422 带原因，订单标为失败
    let (s, v) = checkout(&app, json!({ "plan_id": failing })).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(v["error"].as_str().unwrap().contains("No such price: 'price_fail'"), "{v}");
    assert_eq!(order(db, &only_order_id(db, &failing).await).await.status, "failed");

    // 限量内正好买完剩余的
    let (s, _) = checkout(&app, json!({ "plan_id": limited, "quantity": 1 })).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn checkout_is_rate_limited_per_ip() {
    let app = shop_app().await;
    let peer = new_peer();
    for _ in 0..5 {
        let (s, _) = send(&app, Method::POST, "/shop/checkout", Some("{}".into()), &[], peer).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }
    let (s, v) = send(&app, Method::POST, "/shop/checkout", Some("{}".into()), &[], peer).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::TOO_MANY_REQUESTS, Some("too many requests, please try again later")));
    // 别的 IP 不受影响
    assert_eq!(checkout(&app, json!({})).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn renewal_only_mode_blocks_new_buyers() {
    let app = shop_app().await;
    let db = &app.db.pool;
    let plan_id = create_plan(&app, json!({})).await;
    create_plan(&app, json!({ "name": "Hidden", "enabled": false })).await;
    let u = users::create(db, NewUser { username: "carol".into(), email: "carol@example.com".into(), ..Default::default() }).await.unwrap();
    let u = user(db, &u.id).await;

    // 公开套餐列表：只有启用的 live 套餐，不带内部字段
    let (s, v) = app.get("/shop/plans").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["renewal_only"], false);
    let plans = v["plans"].as_array().unwrap();
    assert_eq!(plans.len(), 1);
    assert_eq!(plans[0]["id"], plan_id.as_str());
    assert_eq!(plans[0]["type"], "one_time");
    assert_eq!(plans[0]["stock_limit"], -1);
    assert!(plans[0].get("stripe_price_id").is_none() && plans[0].get("user_group_ids").is_none());

    let (s, _) = app.call(Method::PUT, "/v1/settings/shop", Some(json!({ "renewal_only": true }))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(app.get("/shop/plans").await.1["renewal_only"], true);

    let (s, v) = checkout(&app, json!({ "plan_id": plan_id })).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::FORBIDDEN, Some("当前暂停新用户购买，仅支持已有用户续费")));
    let (s, v) = checkout(&app, json!({ "plan_id": plan_id, "sub_token": "bogus" })).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::FORBIDDEN, Some("订阅链接无效，未找到对应用户")));
    assert_eq!(count(db, "SELECT COUNT(*) FROM orders").await, 0);

    let (s, _) = checkout(&app, json!({ "plan_id": plan_id, "sub_token": u.sub_token })).await;
    assert_eq!(s, StatusCode::OK);
    let order_id = only_order_id(db, &plan_id).await;
    let o = order(db, &order_id).await;
    // 存过真实邮箱的用户：付款页预填它（同样不用填）
    assert_eq!((o.user_id.as_str(), o.email.as_str()), (u.id.as_str(), "carol@example.com"));
    assert_eq!(fake().checkout_for(&order_id).get("customer_email"), Some("carol@example.com"));
}

#[tokio::test]
async fn webhook_rejects_bad_signatures() {
    let app = shop_app().await;
    let db = &app.db.pool;
    let plan_id = create_plan(&app, json!({})).await;
    checkout(&app, json!({ "plan_id": plan_id })).await;
    let order_id = only_order_id(db, &plan_id).await;
    let body = session_completed(&format!("cs_{order_id}"), &order_id, None).to_string();
    let now = Utc::now().timestamp();
    let invalid = (StatusCode::BAD_REQUEST, Value::String("invalid signature\n".into()));

    // 没有签名头
    let (s, v) = send(&app, Method::POST, "/webhook/stripe", Some(body.clone()), &[], new_peer()).await;
    assert_eq!((s, v), invalid.clone());
    // 签名不对、密钥不对、载荷被改、头格式不对
    assert_eq!(deliver_raw(&app, &body, &format!("t={now},v1={}", "ab".repeat(32))).await, invalid);
    assert_eq!(deliver_raw(&app, &body, &stripe::sign(body.as_bytes(), "whsec_wrong", now)).await, invalid);
    assert_eq!(deliver_raw(&app, &body.replace("cus_123", "cus_evil"), &stripe::sign(body.as_bytes(), WHSEC, now)).await, invalid);
    assert_eq!(deliver_raw(&app, &body, "garbage").await, invalid);
    // 太旧（超过 300 秒）
    assert_eq!(deliver_raw(&app, &body, &stripe::sign(body.as_bytes(), WHSEC, now - 301)).await, invalid);
    assert_eq!(order(db, &order_id).await.status, "pending");

    // 换密钥期间带两个签名，其中一个对即可；290 秒前的也还在容忍范围内（重新取时间：上面几步在负载高时可能就过了 10 秒）
    let now = Utc::now().timestamp();
    let good = stripe::sign(body.as_bytes(), WHSEC, now - 290);
    let rolled = format!("t={},v1={},{}", now - 290, "00".repeat(32), good.split_once(',').unwrap().1);
    assert_eq!(deliver_raw(&app, &body, &rolled).await.0, StatusCode::OK);
    assert_eq!(order(db, &order_id).await.status, "paid");

    // 没配回调密钥：一律拒绝
    settings::delete(db, "stripe_live_webhook_secret").await.unwrap();
    assert_eq!(deliver_raw(&app, &body, &stripe::sign(body.as_bytes(), WHSEC, now)).await, invalid);
    // 旧版单键不再认
    settings::set(db, "stripe_webhook_secret", WHSEC).await.unwrap();
    assert_eq!(deliver_raw(&app, &body, &stripe::sign(body.as_bytes(), WHSEC, now)).await, invalid);
    settings::set(db, "stripe_live_webhook_secret", WHSEC).await.unwrap();
    assert_eq!(deliver_raw(&app, &body, &stripe::sign(body.as_bytes(), WHSEC, now)).await.0, StatusCode::OK);
}

#[tokio::test]
async fn failed_fulfilment_rolls_back_and_redelivery_succeeds() {
    let app = shop_app().await;
    let db = &app.db.pool;
    let plan_id = create_plan(&app, json!({})).await;
    checkout(&app, json!({ "plan_id": plan_id })).await;
    let order_id = only_order_id(db, &plan_id).await;
    let ev = session_completed(&format!("cs_{order_id}"), &order_id, None);

    // 套餐被删：回 500 让 Stripe 重投，订单仍待付款，没建用户
    sqlx::query("CREATE TABLE plans_backup AS SELECT * FROM plans").execute(db).await.unwrap();
    sqlx::query("DELETE FROM plans").execute(db).await.unwrap();
    assert_eq!(deliver(&app, &ev).await, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(order(db, &order_id).await.status, "pending");
    assert_eq!(count(db, "SELECT COUNT(*) FROM users WHERE NOT is_admin").await, 0);

    // 恢复后重投：正常开通
    sqlx::query("INSERT INTO plans SELECT * FROM plans_backup").execute(db).await.unwrap();
    assert_eq!(deliver(&app, &ev).await, StatusCode::OK);
    assert_eq!(order(db, &order_id).await.status, "paid");
    assert_eq!(count(db, "SELECT COUNT(*) FROM users WHERE NOT is_admin").await, 1);
}

#[tokio::test]
async fn unpaid_session_waits_for_async_payment() {
    let app = shop_app().await;
    let db = &app.db.pool;
    let plan_id = create_plan(&app, json!({})).await;
    checkout(&app, json!({ "plan_id": plan_id })).await;
    let order_id = only_order_id(db, &plan_id).await;
    let mut ev = session_completed(&format!("cs_{order_id}"), &order_id, None);
    ev["data"]["object"]["payment_status"] = json!("unpaid");
    assert_eq!(deliver(&app, &ev).await, StatusCode::OK);
    assert_eq!(order(db, &order_id).await.status, "pending");
    ev["type"] = json!("checkout.session.async_payment_succeeded");
    ev["data"]["object"]["payment_status"] = json!("paid");
    assert_eq!(deliver(&app, &ev).await, StatusCode::OK);
    assert_eq!(order(db, &order_id).await.status, "paid");
}

#[tokio::test]
async fn subscription_invoices_renew_once_each() {
    let app = shop_app().await;
    let db = &app.db.pool;
    let plan_id = create_plan(&app, json!({ "type": "subscription", "traffic_limit": 10 * GB, "duration_days": 30 })).await;
    checkout(&app, json!({ "plan_id": plan_id })).await;
    let order_id = only_order_id(db, &plan_id).await;
    assert_eq!(fake().checkout_for(&order_id).get("mode"), Some("subscription"));
    assert_eq!(deliver(&app, &session_completed(&format!("cs_{order_id}"), &order_id, Some("sub_x"))).await, StatusCode::OK);
    let o = order(db, &order_id).await;
    assert_eq!((o.status.as_str(), o.stripe_subscription_id.as_str()), ("paid", "sub_x"));
    let first = user(db, &o.user_id).await;
    let first_expire = first.expire_at.unwrap();

    // 首期账单已由 checkout 处理
    let create = event("invoice.paid", json!({ "id": "in_0", "subscription": "sub_x", "billing_reason": "subscription_create" }));
    assert_eq!(deliver(&app, &create).await, StatusCode::OK);
    assert_eq!(user(db, &o.user_id).await, first);

    // 新版 API：订阅 id 在 parent.subscription_details 里
    common::record_usage(db, &o.user_id, (1000, 0), (1000, 0)).await;
    let cycle = event(
        "invoice.paid",
        json!({ "id": "in_1", "billing_reason": "subscription_cycle",
        "parent": { "type": "subscription_details", "subscription_details": { "subscription": "sub_x" } } }),
    );
    assert_eq!(deliver(&app, &cycle).await, StatusCode::OK);
    let r = user(db, &o.user_id).await;
    assert_eq!(r.expire_at, Some(first_expire + Duration::days(30)));
    assert_eq!((r.traffic_limit, r.used_bytes, r.queued_periods), (10 * GB, 1000, 1));
    assert_eq!(order(db, &order_id).await.last_invoice_id, "in_1");

    // 重投同一张账单：不变
    assert_eq!(deliver(&app, &cycle).await, StatusCode::OK);
    assert_eq!(user(db, &o.user_id).await, r);

    // 旧版 API：订阅 id 在顶层
    let next = event("invoice.paid", json!({ "id": "in_2", "subscription": "sub_x", "billing_reason": "subscription_cycle" }));
    assert_eq!(deliver(&app, &next).await, StatusCode::OK);
    assert_eq!(user(db, &o.user_id).await.expire_at, Some(first_expire + Duration::days(60)));

    // 不认识的订阅、其他事件：忽略
    let other = event("invoice.paid", json!({ "id": "in_3", "subscription": "sub_unknown", "billing_reason": "subscription_cycle" }));
    assert_eq!(deliver(&app, &other).await, StatusCode::OK);
    assert_eq!(deliver(&app, &event("charge.refunded", json!({ "id": "ch_1" }))).await, StatusCode::OK);
}

async fn paid_sub_order(db: &sqlx::PgPool, user_id: &str, sub_id: &str) -> String {
    let id = pulse_panel::ids::next_string();
    sqlx::query(
        "INSERT INTO orders (id, user_id, plan_id, email, stripe_subscription_id, status, amount_cents, quantity, currency, created_at, paid_at)
         VALUES ($1, $2, 'p', 'e@x', $3, 'paid', 100, 1, 'usd', $4, $4)",
    )
    .bind(&id)
    .bind(user_id)
    .bind(sub_id)
    .bind(pulse_panel::time::now())
    .execute(db)
    .await
    .unwrap();
    id
}

#[tokio::test]
async fn subscription_deleted_disables_unless_another_paid_subscription() {
    let app = shop_app().await;
    let db = &app.db.pool;
    let u = users::create(db, NewUser { username: "dave".into(), ..Default::default() }).await.unwrap();
    paid_sub_order(db, &u.id, "sub_a").await;
    let b = paid_sub_order(db, &u.id, "sub_b").await;
    let deleted = event("customer.subscription.deleted", json!({ "id": "sub_a", "object": "subscription", "customer": "cus_1" }));
    assert_eq!(deliver(&app, &deleted).await, StatusCode::OK);
    assert_eq!(user(db, &u.id).await.status, "active");

    sqlx::query("UPDATE orders SET status = 'failed' WHERE id = $1").bind(&b).execute(db).await.unwrap();
    assert_eq!(deliver(&app, &deleted).await, StatusCode::OK);
    assert_eq!(user(db, &u.id).await.status, "disabled");
}

#[tokio::test]
async fn sync_job_follows_stripe_subscription_state() {
    let app = shop_app().await;
    let db = &app.db.pool;
    let in_10d = Utc::now() + Duration::days(10);
    let period_end = (Utc::now() + Duration::days(40)).timestamp();
    let canceled = users::create(db, NewUser { username: "c1".into(), current_plan_id: "p".into(), ..Default::default() }).await.unwrap();
    let c_order = paid_sub_order(db, &canceled.id, "sub_canceled_1").await;
    let short = users::create(db, NewUser { username: "s1".into(), expire_at: Some(in_10d), ..Default::default() }).await.unwrap();
    paid_sub_order(db, &short.id, &format!("sub_active_{period_end}_a")).await;
    let long = users::create(db, NewUser { username: "l1".into(), expire_at: Some(Utc::now() + Duration::days(100)), ..Default::default() }).await.unwrap();
    paid_sub_order(db, &long.id, &format!("sub_active_{period_end}_b")).await;
    let missing = paid_sub_order(db, &short.id, "sub_missing").await;
    let long_before = user(db, &long.id).await;

    pulse_panel::payment::sync::run(&app.state).await.unwrap();

    assert_eq!(order(db, &c_order).await.status, "failed");
    let c = user(db, &canceled.id).await;
    assert_eq!((c.status.as_str(), c.current_plan_id.as_str()), ("disabled", ""));
    assert_eq!(user(db, &short.id).await.expire_at, DateTime::from_timestamp(period_end, 0));
    assert_eq!(user(db, &long.id).await, long_before);
    // 查不到的订阅：跳过，不改
    assert_eq!(order(db, &missing).await.status, "paid");
}

#[tokio::test]
async fn stripe_prices_for_plan_editor() {
    fake();
    let app = TestApp::new().await;
    assert_eq!(app.get("/v1/settings/stripe/prices").await.0, StatusCode::UNAUTHORIZED);
    let app = app.admin().await;
    let (s, v) = app.get("/v1/settings/stripe/prices").await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("stripe not configured")));
    settings::set(&app.db.pool, "stripe_live_secret_key", SECRET_KEY).await.unwrap();
    let (s, v) = app.get("/v1/settings/stripe/prices").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v["prices"],
        json!([
            { "id": "price_1", "nickname": "Basic", "unit_amount": 500, "currency": "usd", "recurring": false, "product_name": "Basic" },
            { "id": "price_2", "nickname": "", "unit_amount": 0, "currency": "cny", "recurring": false, "product_name": "" },
            { "id": "price_3", "nickname": "Monthly", "unit_amount": 1500, "currency": "usd", "recurring": true, "product_name": "Pro" },
        ])
    );
    // 没配密钥就不可用
    settings::delete(&app.db.pool, "stripe_live_secret_key").await.unwrap();
    assert_eq!(app.get("/v1/settings/stripe/prices").await.0, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn unpaid_orders_expire_and_late_payment_still_fulfils() {
    let app = shop_app().await;
    let db = &app.db.pool;
    let plan_id = create_plan(&app, json!({})).await;
    checkout(&app, json!({ "plan_id": plan_id })).await;
    checkout(&app, json!({ "plan_id": plan_id })).await;
    let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM orders ORDER BY id").fetch_all(db).await.unwrap();
    // 第一单 26 小时前下的，结账页早已过期；第二单刚下
    sqlx::query("UPDATE orders SET created_at = $2 WHERE id = $1")
        .bind(&ids[0])
        .bind(pulse_panel::time::format(Utc::now() - Duration::hours(26)))
        .execute(db)
        .await
        .unwrap();
    assert_eq!(pulse_panel::payment::expire_stale_orders(db).await.unwrap(), 1);
    assert_eq!(pulse_panel::payment::expire_stale_orders(db).await.unwrap(), 0);
    assert_eq!((order(db, &ids[0]).await.status.as_str(), order(db, &ids[1]).await.status.as_str()), ("expired", "pending"));
    let (_, v) = app.get(&format!("/v1/shop/order-info?session_id=cs_{}", ids[0])).await;
    assert_eq!(v["status"], "expired");

    // 过期的订单不挡删除套餐，待付款的挡
    let (s, _) = app.call(Method::DELETE, &format!("/v1/plans/{plan_id}"), None).await;
    assert_eq!(s, StatusCode::CONFLICT);

    // 过期后 Stripe 仍确认到账（延迟到账的支付方式）：照常开通
    let ev = session_completed(&format!("cs_{}", ids[0]), &ids[0], None);
    assert_eq!(deliver(&app, &ev).await, StatusCode::OK);
    let o = order(db, &ids[0]).await;
    assert_eq!(o.status, "paid");
    assert!(user(db, &o.user_id).await.username.starts_with("user-"));
}

// ── 按期发放 ──────────────────────────────────────────────────────

async fn buy(db: &sqlx::PgPool, id: &str, gb: i64, count: i64, now: DateTime<Utc>) {
    let mut tx = db.begin().await.unwrap();
    assert!(periods::purchase(&mut tx, id, Purchase { traffic: gb * GB, days: 30, count }, Some("p"), now).await.unwrap());
    tx.commit().await.unwrap();
}

async fn spend(db: &sqlx::PgPool, id: &str, gb: i64) {
    common::record_usage(db, id, (gb * GB, 0), (gb * GB, 0)).await;
}

/// 买 N 份、每次都尽快用完：总共正好能用 N 份，不多不少。
#[tokio::test]
async fn paid_periods_never_grant_more_than_was_bought() {
    let app = shop_app().await;
    let db = &app.db.pool;
    let t0 = pulse_panel::time::parse("2027-01-01T00:00:00Z").unwrap();
    let u = existing_user(db, "carol", 100 * GB, 0, 0, t0 - Duration::days(1)).await;
    buy(db, &u.id, 100, 6, t0).await;
    let mut used = 0;
    let mut now = t0;
    loop {
        let r = user(db, &u.id).await;
        // 流量没用完不能提前开始
        assert_eq!(periods::check_early_start(&r, now), Err(periods::Refusal::TrafficLeft));
        assert!(!periods::start_early(db, &u.id, now, false).await.unwrap());
        spend(db, &u.id, r.traffic_limit / GB).await;
        used += r.traffic_limit / GB;
        now += Duration::days(1);
        // 同时触发几次也只开始一期
        let run = || periods::start_early(db, &u.id, now, false);
        let (a, b, c) = tokio::join!(run(), run(), run());
        match a.unwrap() as u8 + b.unwrap() as u8 + c.unwrap() as u8 {
            0 => break,
            n => assert_eq!(n, 1),
        }
        // 当期剩下的天数作废，新的一期从现在起满 30 天
        assert_eq!(periods::current_end(&user(db, &u.id).await), Some(now + Duration::days(30)));
    }
    assert_eq!(used, 600);
    let r = user(db, &u.id).await;
    assert_eq!(periods::check_early_start(&r, now), Err(periods::Refusal::NoneQueued));
    // 流量用完时续费：马上开始，从现在起 30 天
    buy(db, &u.id, 100, 1, now).await;
    let r = user(db, &u.id).await;
    assert_eq!((r.traffic_limit, r.used_bytes, r.queued_periods, r.expire_at), (100 * GB, 0, 0, Some(now + Duration::days(30))));
}

#[tokio::test]
async fn leftover_carries_between_periods_but_not_past_the_last() {
    let app = shop_app().await;
    let db = &app.db.pool;
    let t0 = pulse_panel::time::parse("2027-01-01T00:00:00Z").unwrap();
    let u = existing_user(db, "dave", 0, 0, 0, t0 - Duration::days(1)).await;
    // 不同套餐混着买，按先后各发各的
    buy(db, &u.id, 100, 1, t0).await;
    buy(db, &u.id, 10, 1, t0).await;
    buy(db, &u.id, 100, 1, t0).await;
    spend(db, &u.id, 40).await;
    assert!(periods::start_due(db, &u.id, t0 + Duration::days(30)).await.unwrap());
    let r = user(db, &u.id).await;
    assert_eq!((r.traffic_limit, r.queued_periods, r.expire_at), (70 * GB, 1, Some(t0 + Duration::days(90))));
    assert!(periods::start_due(db, &u.id, t0 + Duration::days(60)).await.unwrap());
    assert_eq!(user(db, &u.id).await.traffic_limit, 170 * GB);
    // 最后一期过了再续费：剩下的 170 GB 作废
    buy(db, &u.id, 100, 1, t0 + Duration::days(91)).await;
    let r = user(db, &u.id).await;
    assert_eq!((r.traffic_limit, r.expire_at), (100 * GB, Some(t0 + Duration::days(121))));

    // 面板停了两期：补上时连着开始，流量一次补齐
    buy(db, &u.id, 100, 3, t0 + Duration::days(92)).await;
    assert!(periods::start_due(db, &u.id, t0 + Duration::days(155)).await.unwrap());
    let r = user(db, &u.id).await;
    assert_eq!((r.traffic_limit, r.queued_periods), (300 * GB, 1));
    // 管理员把到期时间改到过去：排队的不再开始
    sqlx::query("UPDATE users SET expire_at = '2027-01-02T00:00:00Z' WHERE id = $1").bind(&u.id).execute(db).await.unwrap();
    assert!(!periods::start_due(db, &u.id, t0 + Duration::days(200)).await.unwrap());
}

/// 老用户的剩余天数换成排队的期：到期时间和剩余流量不变，手里剩余流量已抵得上的期不再发。
#[tokio::test]
async fn migration_turns_leftover_days_into_periods() {
    let app = shop_app().await;
    let db = &app.db.pool;
    let now = Utc::now();
    // 旧规则：剩余超过 30 天就能扣 30 天清零一次，再用满整个额度；换算后总量不能变少
    // (用户, 额度, 已用, 剩余天数, 重置方式, 应排队的期数)
    let cases = [
        ("days-only", 100, 48, 725, "no_reset", 24),
        ("prepaid", 613, 331, 342, "no_reset", 11),
        ("one-left", 200, 164, 37, "no_reset", 1),
        ("stacked", 484, 139, 73, "no_reset", 2),
        ("just-over", 10, 0, 30, "no_reset", 1),
        ("short", 100, 100, 20, "no_reset", 0),
        ("expired", 100, 0, -40, "no_reset", 0),
        ("monthly", 100, 0, 300, "month", 0),
    ];
    for (name, limit, used, days, strategy, _) in cases {
        let u = existing_user(db, name, limit * GB, used * GB, 0, now + Duration::days(days) + Duration::hours(1)).await;
        sqlx::query("UPDATE users SET data_limit_reset_strategy = $2 WHERE id = $1").bind(&u.id).bind(strategy).execute(db).await.unwrap();
    }
    let before = pulse_panel::model::User::list(db).await.unwrap();
    sqlx::raw_sql("DROP TABLE user_periods").execute(db).await.unwrap();
    sqlx::raw_sql(include_str!("../migrations/113_user_periods.sql")).execute(db).await.unwrap();
    for b in before {
        let a = user(db, &b.id).await;
        assert_eq!((a.expire_at, a.traffic_limit, a.used_bytes), (b.expire_at, b.traffic_limit, b.used_bytes));
        let (limit, want) = cases.iter().find(|c| c.0 == a.username).map_or((0, 0), |c| (c.1, c.5));
        assert_eq!((a.queued_periods, a.queued_days, a.queued_bytes), (want, want * 30, want * limit * GB), "{}", a.username);
    }
}

/// 按月重置的用户在商店买一份：改为按期发放，剩余几个月的流量换成排队的期，不作废。
#[tokio::test]
async fn purchase_by_monthly_user_keeps_remaining_months() {
    let app = shop_app().await;
    let db = &app.db.pool;
    let now = Utc::now();
    for (name, used, start_now) in [("some-left", 20, 0), ("used-up", 50, 1)] {
        let u = existing_user(db, name, 50 * GB, used * GB, 0, now + Duration::days(284) + Duration::hours(1)).await;
        sqlx::query("UPDATE users SET data_limit_reset_strategy = 'month', plan_traffic_limit_bytes = $2 WHERE id = $1")
            .bind(&u.id)
            .bind(50 * GB)
            .execute(db)
            .await
            .unwrap();
        let mut tx = db.begin().await.unwrap();
        let bought = periods::Purchase { traffic: 10 * GB, days: 30, count: 1 };
        assert!(periods::purchase(&mut tx, &u.id, bought, Some("p"), now).await.unwrap());
        tx.commit().await.unwrap();
        let r = user(db, &u.id).await;
        // 284 天 = 当期 + 9 个月；流量用完的马上开始其中一期
        assert_eq!(r.data_limit_reset_strategy, "no_reset");
        assert_eq!((r.queued_periods, r.queued_bytes), (10 - start_now, (9 - start_now) * 50 * GB + 10 * GB), "{name}");
        assert_eq!((r.traffic_limit, r.exhausted()), (50 * GB, false), "{name}");
    }
}
