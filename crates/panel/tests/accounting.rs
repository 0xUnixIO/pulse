//! 用量入账：增量、倍率、重复报告、节点重启、账本、刚用完流量的用户。

mod common;

use chrono::Utc;
use common::TestDb;
use pulse_api::report::{AccountUsage, ListenerUsage, Usage};
use pulse_api::wire::UsageReport;
use pulse_panel::accounting::apply;
use pulse_panel::domain::users::{NewUser, create};
use pulse_panel::model::User;
use pulse_panel::nodecfg::Snapshot;

async fn seed(db: &TestDb) {
    sqlx::raw_sql(
        "INSERT INTO nodes (id, name, address) VALUES ('n1', 'n1', '203.0.113.1');
         INSERT INTO inbounds (id, node_id, protocol, tag, port, traffic_rate) VALUES
            ('ib-a', 'n1', 'anytls', 'anytls-1', 1, 2.0),
            ('ib-s', 'n1', 'shadowsocks', 'ss-2', 2, 0.5);",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    create(&db.pool, NewUser { username: "alice".into(), traffic_limit: 5_000, ..Default::default() }).await.unwrap();
    create(&db.pool, NewUser { username: "bob".into(), ..Default::default() }).await.unwrap();
}

fn account(user: &str, inbound: &str, up: u64, down: u64) -> AccountUsage {
    AccountUsage { user: user.into(), inbound: inbound.into(), up, down, connections: 1, sources: vec![], nic: Default::default() }
}

fn report(started_at: u64, seq: u64, accounts: Vec<AccountUsage>, relay: (u64, u64)) -> UsageReport {
    UsageReport {
        seq,
        usage: Usage {
            started_at,
            accounts,
            listeners: vec![ListenerUsage { tag: "line".into(), up: relay.0, down: relay.1, connections: 0 }],
            ..Default::default()
        },
    }
}

async fn user(db: &TestDb, name: &str) -> User {
    User::select(&db.pool, "username = $1", &[name]).await.unwrap().pop().unwrap()
}

async fn daily(db: &TestDb, name: &str) -> (i64, i64, i64, i64) {
    sqlx::query_as(
        "SELECT SUM(d.billed_up)::int8, SUM(d.billed_down)::int8, SUM(d.up_bytes)::int8, SUM(d.down_bytes)::int8
         FROM usage_daily d JOIN users u ON u.id = d.user_id WHERE u.username = $1",
    )
    .bind(name)
    .fetch_one(&db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn deltas_rates_duplicates_and_restarts() {
    let db = TestDb::new().await;
    seed(&db).await;
    let snap = Snapshot::load(&db.pool, 0).await.unwrap();
    let now = Utc::now();

    // 第一份：alice 在 AnyTLS（倍率 2）上 1000/2000，bob 在 Shadowsocks（倍率 0.5）上 100/0，中转端口 10/20
    let r1 = report(1, 1, vec![account("alice", "anytls-1", 1000, 2000), account("bob", "ss-2", 100, 0)], (10, 20));
    let out = apply(&db.pool, &snap, "n1", &r1, now).await.unwrap();
    assert!(!out.duplicate);
    let alice = user(&db, "alice").await;
    // 测不了网卡的节点（这里的报告没有实测）：网卡字节就是代理数据；计费 = 字节 × 倍率，没有别的系数
    assert_eq!((alice.upload_bytes, alice.download_bytes, alice.used_bytes), (2000, 4000, 6000));
    assert_eq!((alice.raw_upload_bytes, alice.raw_download_bytes), (1000, 2000));
    assert!(alice.online_at.is_some());
    let bob = user(&db, "bob").await;
    assert_eq!((bob.upload_bytes, bob.raw_upload_bytes), (50, 100));
    assert_eq!(daily(&db, "alice").await, (2000, 4000, 1000, 2000));
    // 账本里代理数据也记上
    let (kinds, payload): (Vec<String>, i64) = sqlx::query_as(
        "SELECT array_agg(DISTINCT d.kind), SUM(d.payload_bytes)::int8 FROM usage_daily d JOIN users u ON u.id = d.user_id WHERE u.username = 'alice'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!((kinds, payload), (vec!["user".to_string()], 3000));
    // alice 限额 5000，这次用到 6000：刚用完
    assert_eq!(out.newly_limited, vec![alice.id.clone()]);

    // 同一份再来一次：不重复入账
    assert!(apply(&db.pool, &snap, "n1", &r1, now).await.unwrap().duplicate);
    assert_eq!(user(&db, "alice").await.upload_bytes, 2000);

    // 下一份累计值：只记增量；alice 已经超限，不再算“刚用完”
    let r2 = report(1, 2, vec![account("alice", "anytls-1", 1500, 2000), account("bob", "ss-2", 100, 0)], (10, 20));
    let out = apply(&db.pool, &snap, "n1", &r2, now).await.unwrap();
    assert_eq!(user(&db, "alice").await.upload_bytes, 2000 + 1000);
    assert!(out.newly_limited.is_empty());
    assert!(!out.users.contains_key("bob"), "没有新流量的用户不动");

    // 节点进程重启：started_at 变了，计数器从零开始，整份都是增量（哪怕 seq 更小）
    let r3 = report(2, 1, vec![account("alice", "anytls-1", 100, 0)], (0, 0));
    apply(&db.pool, &snap, "n1", &r3, now).await.unwrap();
    assert_eq!(user(&db, "alice").await.upload_bytes, 2000 + 1000 + 200);
    // 重启前的旧报告迟到：按新游标比较，是重启后的“重复”还是新增由 started_at 决定，这里不会倒扣
    let alice_before = user(&db, "alice").await.upload_bytes;
    apply(&db.pool, &snap, "n1", &report(2, 1, vec![account("alice", "anytls-1", 100, 0)], (0, 0)), now).await.unwrap();
    assert_eq!(user(&db, "alice").await.upload_bytes, alice_before);
}

#[tokio::test]
async fn unknown_users_and_inbounds_do_not_break_accounting() {
    let db = TestDb::new().await;
    seed(&db).await;
    let snap = Snapshot::load(&db.pool, 0).await.unwrap();
    // 已删除的用户、配置里已经没有的入站（倍率按 1）
    let r = report(1, 1, vec![account("ghost", "anytls-1", 5, 5), account("bob", "old-tag", 10, 0)], (0, 0));
    let out = apply(&db.pool, &snap, "n1", &r, Utc::now()).await.unwrap();
    assert_eq!(user(&db, "bob").await.upload_bytes, 10);
    assert!(out.newly_limited.is_empty());
}
