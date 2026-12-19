//! 共用数据层按线上库的真实列类型读写（线上库从 SQLite 迁来，很多列可为空、整数列是 bigint）。

mod common;

use common::TestDb;
use pulse_panel::model::{Host, Inbound, Node, User, UserInbound};
use serde_json::json;

#[tokio::test]
async fn reads_rows_shaped_like_production() {
    let db = TestDb::new().await;
    let p = &db.pool;
    sqlx::raw_sql(
        "INSERT INTO users (id, username, status, expire_at, traffic_limit_bytes, created_at, sub_token, secret, password, is_admin)
           VALUES ('u1', 'alice', 'active', '2028-08-31T00:00:00Z', 100, '2026-11-07T14:14:02.343982561Z', 'tok', 'sec', '', FALSE);
         INSERT INTO usage_daily (date, node_id, user_id, kind, billed_up, billed_down) VALUES ('2026-12-01', 'n1', 'u1', 'user', 20, 50), ('2026-12-02', 'n1', 'u1', 'user', 10, 30);
         INSERT INTO users (id, username, status, created_at, secret, password, is_admin, online_at)
           VALUES ('u2', 'bob', NULL, '2026-05-08 09:34:04.173201+00', '', '', FALSE, '');
         INSERT INTO nodes (id, name, address, expire_at, disabled)
           VALUES ('n1', 'AT&T', '203.0.113.20', NULL, false), ('n2', 'DMIT', '198.51.100.10', NULL, false);
         INSERT INTO inbounds (id, node_id, protocol, tag, port, method, password, relay_to, traffic_rate)
           VALUES ('i1', 'n1', 'shadowsocks', 'ss-1', 23941, '2022-blake3-aes-128-gcm', 'psk', NULL, 1),
                  ('i2', 'n2', 'anytls', 'at-1', 0, '', '', 'n1', 2);
         INSERT INTO hosts (id, inbound_id, remark, address, port, sni, allow_insecure, country)
           VALUES ('h1', 'i2', '', 'cdn.example', 443, '', true, 'US');
         INSERT INTO user_inbounds (id, user_id, inbound_id, created_at)
           VALUES ('a1', 'u1', 'i1', '2026-12-13T03:44:04.060244948Z');",
    )
    .execute(p)
    .await
    .unwrap();

    let alice = User::get(p, "u1").await.unwrap().unwrap();
    // 已用流量是账本求和；超出限额即 limited
    assert_eq!((alice.upload_bytes, alice.download_bytes, alice.used_bytes), (30, 80, 110));
    assert_eq!(alice.effective_status(), "limited");
    let j = serde_json::to_value(&alice).unwrap();
    assert_eq!(j["created_at"], "2026-11-07T14:14:02.343982561Z");
    assert_eq!(j["expire_at"], "2028-08-31T00:00:00Z");
    assert!(j.get("online_at").is_none(), "空时间省略");
    assert!(j.get("note").is_none());
    assert_eq!(j["is_admin"], false);

    let bob = User::by_sub_token(p, "").await.unwrap();
    assert!(bob.is_none() || bob.unwrap().id == "u2");
    let bob = User::get(p, "u2").await.unwrap().unwrap();
    assert_eq!((bob.status.as_str(), bob.online_at), ("active", None));
    assert_eq!(serde_json::to_value(&bob).unwrap()["created_at"], "2026-05-08T09:34:04.173201Z");

    let node = Node::get(p, "n1").await.unwrap().unwrap();
    assert_eq!(node.public_host().as_deref(), Some("203.0.113.20"));
    assert_eq!(serde_json::to_value(&node).unwrap()["expire_at"], json!(null));

    let ibs = Inbound::list(p).await.unwrap();
    assert_eq!(ibs.len(), 2);
    let relay = ibs.iter().find(|i| i.id == "i2").unwrap();
    assert_eq!(relay.relay_to(), Some("n1"));
    assert_eq!(ibs.iter().find(|i| i.id == "i1").unwrap().relay_to(), None);
    assert_eq!(relay.traffic_rate, 2.0);

    let hosts = Host::list(p).await.unwrap();
    assert_eq!(hosts[0].server_name(), "cdn.example");
    let hj = serde_json::to_value(&hosts[0]).unwrap();
    assert_eq!((hj["allow_insecure"].as_bool(), hj["port"].as_i64()), (Some(true), Some(443)));
    assert!(hj.get("sni").is_none());

    let acc = UserInbound::by_user(p, "u1").await.unwrap();
    assert_eq!(serde_json::to_value(&acc[0]).unwrap()["created_at"], "2026-12-13T03:44:04.060244948Z");
}

#[tokio::test]
async fn migration_110_takes_test_plans_off_sale() {
    let db = TestDb::new().await;
    let p = &db.pool;
    // 退回到 110 之前：plans 还有 mode 列，settings 里还有测试环境的键
    sqlx::raw_sql(
        "ALTER TABLE plans ADD COLUMN mode text DEFAULT '';
         INSERT INTO plans (id, name, enabled, mode) VALUES ('live', 'L', 1, 'live'), ('test', 'T', 1, 'test'), ('blank', 'B', 1, '');
         INSERT INTO settings (key, value) VALUES ('stripe_mode', 'live'), ('stripe_test_secret_key', 'sk_test_x'),
            ('stripe_test_webhook_secret', 'whsec_x'), ('stripe_live_secret_key', 'sk_live_x');
         DELETE FROM schema_migrations WHERE version = 110;",
    )
    .execute(p)
    .await
    .unwrap();
    pulse_panel::db::migrate(p).await.unwrap();

    // 原来买不了的（测试、未标环境）下架，正式的不动
    let plans: Vec<(String, i64)> = sqlx::query_as("SELECT id, enabled::int8 FROM plans ORDER BY id").fetch_all(p).await.unwrap();
    assert_eq!(plans, [("blank".into(), 0), ("live".into(), 1), ("test".into(), 0)]);
    let has_mode: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_name = 'plans' AND column_name = 'mode')")
        .fetch_one(p)
        .await
        .unwrap();
    assert!(!has_mode);
    let keys: Vec<String> = sqlx::query_scalar("SELECT key FROM settings WHERE key LIKE 'stripe%' ORDER BY key").fetch_all(p).await.unwrap();
    assert_eq!(keys, ["stripe_live_secret_key"]);
}
