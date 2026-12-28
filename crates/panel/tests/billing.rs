//! 管理后台的计费接口：套餐、订单、商店和 Stripe 设置。

mod common;

use axum::http::{Method, StatusCode};
use common::TestApp;
use pulse_panel::model::settings;
use serde_json::{Value, json};

fn plan_body() -> Value {
    json!({ "name": " Basic ", "description": "d", "type": "one_time", "price_cents": 500, "currency": "", "stripe_price_id": "price_1",
        "traffic_limit": 1024, "duration_days": 30, "user_group_ids": "g1,g2",
        "sort_order": 2, "enabled": true, "stock_limit": 0 })
}

#[tokio::test]
async fn admin_routes_need_login() {
    let app = TestApp::new().await;
    for path in ["/v1/plans", "/v1/plans/1", "/v1/orders", "/v1/settings/shop", "/v1/settings/stripe", "/v1/settings/stripe/prices"] {
        assert_eq!(app.get(path).await.0, StatusCode::UNAUTHORIZED, "{path}");
    }
    assert_eq!(app.call(Method::POST, "/v1/plans", Some(plan_body())).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn plans_crud() {
    let app = TestApp::new().await.admin().await;
    let db = &app.db.pool;

    let (s, v) = app.raw(Method::POST, "/v1/plans", Some(b"{".to_vec()), "application/json").await;
    assert_eq!((s, serde_json::from_slice::<Value>(&v).unwrap()["error"].clone()), (StatusCode::BAD_REQUEST, json!("invalid json body")));
    let (s, v) = app.call(Method::POST, "/v1/plans", Some(json!({ "name": "  " }))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("name is required")));

    // 没有用户组（没填，或填的组都不存在）的套餐不能上架，可以存成下架
    let no_group = json!("enabled plan needs a user group");
    let (s, v) = app.call(Method::POST, "/v1/plans", Some(plan_body())).await;
    assert_eq!((s, &v["error"]), (StatusCode::BAD_REQUEST, &no_group));
    sqlx::query("INSERT INTO user_groups (id, name) VALUES ('g1', 'vip')").execute(db).await.unwrap();
    let mut bare = plan_body();
    bare["user_group_ids"] = json!("");
    let (s, v) = app.call(Method::POST, "/v1/plans", Some(bare.clone())).await;
    assert_eq!((s, &v["error"]), (StatusCode::BAD_REQUEST, &no_group));

    // 新建：默认值（币种 usd、限量 0 视为不限）
    let (s, created) = app.call(Method::POST, "/v1/plans", Some(plan_body())).await;
    assert_eq!(s, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_string();
    assert_eq!(id.len(), 18);
    let mut want = plan_body();
    want["name"] = json!("Basic");
    want["currency"] = json!("usd");
    want["stock_limit"] = json!(-1);
    want["stock_sold"] = json!(0);
    want["id"] = json!(id);
    want["created_at"] = created["created_at"].clone();
    assert_eq!(created, want);
    assert!(pulse_panel::time::parse(created["created_at"].as_str().unwrap()).is_some());

    // 第二个套餐排在前面（sort_order 小）
    let (_, second) = app.call(Method::POST, "/v1/plans", Some(json!({ "name": "Pro", "sort_order": 1, "stock_limit": 5 }))).await;
    assert_eq!(second["stock_limit"], 5);
    let (s, v) = app.get("/v1/plans").await;
    assert_eq!(s, StatusCode::OK);
    let names: Vec<&str> = v["plans"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Pro", "Basic"]);
    assert_eq!(app.get(&format!("/v1/plans/{id}")).await.1, created);

    // 已上架的套餐不能清空用户组；同时下架就可以
    let (s, v) = app.call(Method::PUT, &format!("/v1/plans/{id}"), Some(bare.clone())).await;
    assert_eq!((s, &v["error"]), (StatusCode::BAD_REQUEST, &no_group));
    assert_eq!(app.get(&format!("/v1/plans/{id}")).await.1, created);
    bare["enabled"] = json!(false);
    assert_eq!(app.call(Method::PUT, &format!("/v1/plans/{id}"), Some(bare)).await.0, StatusCode::OK);

    // 编辑：已售数量和创建时间保留
    sqlx::query("UPDATE plans SET stock_sold = 7 WHERE id = $1").bind(&id).execute(db).await.unwrap();
    let mut edit = plan_body();
    edit["name"] = json!("Basic+");
    edit["enabled"] = json!(false);
    edit["stock_limit"] = json!(20);
    edit["type"] = json!("subscription");
    let (s, v) = app.call(Method::PUT, &format!("/v1/plans/{id}"), Some(edit)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["name"].as_str(), v["enabled"].as_bool(), v["type"].as_str()), (Some("Basic+"), Some(false), Some("subscription")));
    assert_eq!((v["stock_limit"].as_i64(), v["stock_sold"].as_i64()), (Some(20), Some(7)));
    assert_eq!(v["created_at"], created["created_at"]);
    // 限量 0 但已售过：保持 0（售罄），不当成不限量
    let mut zero = plan_body();
    zero["stock_limit"] = json!(0);
    assert_eq!(app.call(Method::PUT, &format!("/v1/plans/{id}"), Some(zero)).await.1["stock_limit"], 0);

    let (s, v) = app.call(Method::PUT, "/v1/plans/missing", Some(plan_body())).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("plan not found")));
    let (s, v) = app.raw(Method::PUT, &format!("/v1/plans/{id}"), Some(b"[".to_vec()), "application/json").await;
    assert_eq!((s, serde_json::from_slice::<Value>(&v).unwrap()["error"].clone()), (StatusCode::BAD_REQUEST, json!("invalid json body")));
    assert_eq!(app.get("/v1/plans/missing").await.1["error"], "plan not found");

    // 有待付款订单或在续费的订阅时不能删（之后的 Stripe 回调要按套餐开通），只能下架
    let p = &app.db.pool;
    let recent = pulse_panel::time::format(chrono::Utc::now() - chrono::Duration::hours(1));
    for (status, sub) in [("pending", ""), ("paid", "sub_1")] {
        sqlx::query("INSERT INTO orders (id, plan_id, status, stripe_subscription_id, created_at) VALUES ('o1', $1, $2, $3, $4)")
            .bind(&id)
            .bind(status)
            .bind(sub)
            .bind(&recent)
            .execute(p)
            .await
            .unwrap();
        let (s, v) = app.call(Method::DELETE, &format!("/v1/plans/{id}"), None).await;
        assert_eq!((s, v["error"].as_str()), (StatusCode::CONFLICT, Some("plan has pending orders or active subscriptions")), "{status}");
        sqlx::query("DELETE FROM orders").execute(p).await.unwrap();
    }
    // 已完成的一次性订单、已过期的订单不挡删除
    let stale = pulse_panel::time::format(chrono::Utc::now() - chrono::Duration::hours(25));
    sqlx::query("INSERT INTO orders (id, plan_id, status, created_at) VALUES ('o2', $1, 'paid', $2), ('o3', $1, 'expired', $2)")
        .bind(&id)
        .bind(&stale)
        .execute(p)
        .await
        .unwrap();

    let (s, v) = app.call(Method::DELETE, &format!("/v1/plans/{id}"), None).await;
    assert_eq!((s, v), (StatusCode::OK, json!({ "deleted": true })));
    let (s, v) = app.call(Method::DELETE, &format!("/v1/plans/{id}"), None).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("plan not found")));
    assert_eq!(app.get("/v1/plans").await.1["plans"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn orders_newest_first() {
    let app = TestApp::new().await.admin().await;
    let db = &app.db.pool;
    assert_eq!(app.get("/v1/orders").await.1, json!({ "orders": [] }));
    sqlx::query(
        "INSERT INTO orders (id, user_id, plan_id, email, stripe_session_id, status, amount_cents, quantity, currency, created_at, paid_at)
         VALUES ('o1', 'u1', 'p1', 'a@x', 'cs_1', 'paid', 500, 2, 'usd', '2026-12-01T00:00:00Z', '2026-12-01T00:05:00.5Z'),
                ('o2', NULL, 'p1', 'b@x', NULL, 'pending', 100, 1, 'usd', '2026-12-02T00:00:00Z', NULL)",
    )
    .execute(db)
    .await
    .unwrap();
    let (s, v) = app.get("/v1/orders").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        v["orders"],
        json!([
            { "id": "o2", "user_id": "", "plan_id": "p1", "email": "b@x", "stripe_session_id": "", "stripe_subscription_id": "",
              "stripe_customer_id": "", "status": "pending", "amount_cents": 100, "quantity": 1, "currency": "usd",
              "created_at": "2026-12-02T00:00:00Z", "paid_at": null, "last_invoice_id": "" },
            { "id": "o1", "user_id": "u1", "plan_id": "p1", "email": "a@x", "stripe_session_id": "cs_1", "stripe_subscription_id": "",
              "stripe_customer_id": "", "status": "paid", "amount_cents": 500, "quantity": 2, "currency": "usd",
              "created_at": "2026-12-01T00:00:00Z", "paid_at": "2026-12-01T00:05:00.5Z", "last_invoice_id": "" },
        ])
    );
}

#[tokio::test]
async fn shop_settings() {
    let app = TestApp::new().await.admin().await;
    assert_eq!(app.get("/v1/settings/shop").await.1, json!({ "base_url": "", "renewal_only": false }));
    // 前端分开保存：只改传了的字段
    let (s, v) = app.call(Method::PUT, "/v1/settings/shop", Some(json!({ "base_url": "https://shop.example" }))).await;
    assert_eq!((s, v), (StatusCode::OK, json!({ "saved": true })));
    app.call(Method::PUT, "/v1/settings/shop", Some(json!({ "renewal_only": true }))).await;
    assert_eq!(app.get("/v1/settings/shop").await.1, json!({ "base_url": "https://shop.example", "renewal_only": true }));
    app.call(Method::PUT, "/v1/settings/shop", Some(json!({ "renewal_only": false }))).await;
    assert_eq!(settings::get_or_empty(&app.db.pool, "shop_renewal_only").await.unwrap(), "false");
    let (s, v) = app.call(Method::PUT, "/v1/settings/shop", Some(json!({ "renewal_only": "yes" }))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid json")));
}

#[tokio::test]
async fn stripe_settings_are_masked_and_mask_round_trips() {
    let app = TestApp::new().await.admin().await;
    let db = &app.db.pool;
    assert_eq!(app.get("/v1/settings/stripe").await.1, json!({ "secret_key": "", "webhook_secret": "" }));

    let (s, v) = app
        .call(Method::PUT, "/v1/settings/stripe", Some(json!({ "secret_key": "sk_live_abcdefghijklmnop1234", "webhook_secret": "whsec_abcdefghijklmnop5678" })))
        .await;
    assert_eq!((s, v), (StatusCode::OK, json!({ "saved": true })));
    let (_, got) = app.get("/v1/settings/stripe").await;
    assert_eq!(got, json!({ "secret_key": "sk_live_****1234", "webhook_secret": "whsec_ab****5678" }));

    // 前端把打码值原样传回：不覆盖；空值也不覆盖
    app.call(Method::PUT, "/v1/settings/stripe", Some(json!({ "secret_key": got["secret_key"], "webhook_secret": "" }))).await;
    assert_eq!(settings::get_or_empty(db, "stripe_live_secret_key").await.unwrap(), "sk_live_abcdefghijklmnop1234");
    assert_eq!(settings::get_or_empty(db, "stripe_live_webhook_secret").await.unwrap(), "whsec_abcdefghijklmnop5678");
    let (s, v) = app.call(Method::PUT, "/v1/settings/stripe", Some(json!(1))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid json")));
}
