//! 仪表盘统计接口。

mod common;

use axum::http::StatusCode;
use chrono::{Duration, Utc};
use common::TestApp;

async fn seed(app: &TestApp) {
    let p = &app.db.pool;
    let now = Utc::now();
    let fmt = pulse_panel::time::format;
    sqlx::raw_sql(
        "INSERT INTO nodes (id, name, disabled) VALUES ('n1', 'Tokyo', false), ('n2', 'Osaka', false), ('n3', 'Off', true);
         INSERT INTO tickets (id, user_id, status) VALUES ('t1', 'u1', 'open'), ('t2', 'u1', 'closed'), ('t3', 'u2', 'open');",
    )
    .execute(p)
    .await
    .unwrap();
    for (id, name, status, limit, up, down, online, expire) in [
        ("u1", "alice", "active", 0i64, 30i64, 70i64, Some(fmt(now - Duration::seconds(30))), Some(fmt(now + Duration::days(2)))),
        ("u2", "bob", "active", 50, 40, 20, None, None),
        ("u3", "carol", "active", 0, 0, 0, None, Some(fmt(now - Duration::days(1)))),
        ("u4", "dave", "disabled", 0, 5, 5, Some(fmt(now - Duration::minutes(10))), None),
    ] {
        sqlx::query(
            "INSERT INTO users (id, username, status, traffic_limit_bytes, online_at, expire_at, connections, devices, created_at, secret, password)
             VALUES ($1, $2, $3, $4, $5, $6, 2, 1, $7, '', '')",
        )
        .bind(id)
        .bind(name)
        .bind(status)
        .bind(limit)
        .bind(online)
        .bind(expire)
        .bind(fmt(now))
        .execute(p)
        .await
        .unwrap();
        common::record_usage(p, id, (up, down), (up, down)).await;
    }
}

#[tokio::test]
async fn summary() {
    let mut app = TestApp::new().await.admin().await;
    let token = app.token.take();
    assert_eq!(app.get("/v1/stats").await.0, StatusCode::UNAUTHORIZED);
    app.token = token;
    seed(&app).await;

    let (s, v) = app.get("/v1/stats").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // 停用的节点不算；管理员不是订阅用户，不算
    assert_eq!((v["nodes_count"].as_i64(), v["users_count"].as_i64()), (Some(2), Some(4)));
    assert_eq!(
        (v["active_users_count"].as_i64(), v["limited_users_count"].as_i64(), v["expired_users_count"].as_i64(), v["disabled_users_count"].as_i64()),
        (Some(1), Some(1), Some(1), Some(1))
    );
    assert_eq!((v["online_users_count"].as_i64(), v["expiring_users_count"].as_i64()), (Some(1), Some(1)));
    assert_eq!((v["total_connections"].as_i64(), v["total_devices"].as_i64()), (Some(8), Some(4)));
    assert_eq!(v["open_tickets_count"], 2);
    assert_eq!(v["grafana_url"], "");
    // 流量图表都在 Grafana，后台不再出
    for gone in ["daily_traffic", "node_period_stats", "top_users", "total_used_bytes", "node_stats"] {
        assert!(v.get(gone).is_none(), "{gone}");
    }
    for path in ["/v1/stats/nodes/n1/today-users", "/v1/stats/users/alice/today-nodes", "/v1/nodes/n1/traffic", "/v1/stats/nic"] {
        assert_eq!(app.get(path).await.0, StatusCode::NOT_FOUND, "{path}");
    }
}

/// 按网卡实测入账：落地 n1 上的用户、中转 n2 上的线路按落地上各用户的实测量分摊，都记进账本 `usage_daily`。
#[tokio::test]
async fn nic_measurement_and_relay_share() {
    use pulse_api::report::{AccountUsage, LineUsage, ListenerUsage, NicBytes, Usage};
    use pulse_api::wire::UsageReport;
    use pulse_panel::accounting::apply;
    use pulse_panel::domain::users::{NewUser, create};
    use pulse_panel::nodecfg::Snapshot;

    let app = TestApp::new().await.admin().await;
    let p = &app.db.pool;
    sqlx::raw_sql(
        "INSERT INTO nodes (id, name, address) VALUES ('n1', 'landing', '203.0.113.1'), ('n2', 'relay', '203.0.113.2');
         INSERT INTO inbounds (id, node_id, protocol, tag, port, traffic_rate) VALUES ('ib-a', 'n1', 'anytls', 'anytls-1', 1, 1.0),
            ('ib-ss', 'n1', 'shadowsocks', 'ss-8', 8, 1.0);
         INSERT INTO inbounds (id, node_id, protocol, tag, port, traffic_rate, relay_to) VALUES ('ib-r', 'n2', 'anytls', 'anytls-9', 0, 2.0, 'n1');",
    )
    .execute(p)
    .await
    .unwrap();
    for name in ["alice", "bob"] {
        create(p, NewUser { username: name.into(), ..Default::default() }).await.unwrap();
    }
    let snap = Snapshot::load(p, 0).await.unwrap();
    let now = Utc::now();
    let acct = |user: &str, inbound: &str, up: u64, down: u64, rx: u64, tx: u64| AccountUsage {
        user: user.into(),
        inbound: inbound.into(),
        up,
        down,
        connections: 1,
        sources: vec![],
        nic: NicBytes { rx, tx },
    };
    let landing = |seq: u64, alice_direct: (u64, u64)| UsageReport {
        seq,
        usage: Usage {
            started_at: 1,
            nic_measured: true,
            accounts: vec![
                acct("alice", "anytls-1", 100, 900, alice_direct.0, alice_direct.1),
                acct("alice", "anytls-9", 200, 300, 300, 900),
                acct("bob", "anytls-9", 50, 50, 100, 300),
            ],
            ..Default::default()
        },
    };
    apply(p, &snap, "n1", &landing(1, (600, 1600)), now).await.unwrap();
    let relay = UsageReport {
        seq: 1,
        usage: Usage {
            started_at: 1,
            nic_measured: true,
            listeners: vec![ListenerUsage { tag: "entry".into(), up: 100, down: 100, connections: 0 }],
            lines: vec![LineUsage { tag: "anytls-9".into(), nic: NicBytes { rx: 1000, tx: 1000 } }],
            other_nic: NicBytes { rx: 10, tx: 20 },
            ..Default::default()
        },
    };
    apply(p, &snap, "n2", &relay, now).await.unwrap();
    // 下一份累计值：只记增量（alice 直连多了 100/100 网卡字节，代理数据没变）
    apply(p, &snap, "n1", &landing(2, (700, 1700)), now).await.unwrap();

    // 计费按实测：落地上 alice 直连 2400（倍率 1）+ 经中转 1200（倍率 2）= 4800，中转那一跳分到 1500 × 2 = 3000；
    // 上下行按代理数据比例拆。bob 落地 400 × 2 + 中转 500 × 2 = 1800。
    let billed = |name: &'static str| async move {
        let u = pulse_panel::model::User::select(p, "username = $1", &[name]).await.unwrap().pop().unwrap();
        (u.upload_bytes, u.download_bytes, u.raw_upload_bytes, u.raw_download_bytes)
    };
    let a = billed("alice").await;
    assert_eq!(a.0 + a.1, 4800 + 3000, "alice 计费 {a:?}");
    assert_eq!(a.2 + a.3, 2400 + 1200 + 1500, "alice 原始 = 实测 {a:?}");
    let b = billed("bob").await;
    assert_eq!((b.0 + b.1, b.2 + b.3), (1800, 900), "bob {b:?}");
    assert_eq!((b.0, b.1), (900, 900), "bob 上下行代理数据各半");
    // 中转那一跳记在中转节点名下
    let on_relay: (i64, i64) =
        sqlx::query_as("SELECT SUM(d.billed_up + d.billed_down)::int8, SUM(d.up_bytes + d.down_bytes)::int8 FROM usage_daily d WHERE d.node_id = 'n2'")
            .fetch_one(p)
            .await
            .unwrap();
    assert_eq!(on_relay, (4000, 2000));

    // 账本：每个入站一行，中转那一跳记在中转节点名下、标上线路；上下行按代理数据比例拆，计费乘入站倍率
    type Row = (String, String, String, i64, i64, i64, i64, i64);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT d.node_id, d.kind, d.inbound, d.up_bytes, d.down_bytes, d.billed_up, d.billed_down, d.payload_bytes
         FROM usage_daily d JOIN users u ON u.id = d.user_id WHERE u.username = 'alice' ORDER BY 1, 2, 3",
    )
    .fetch_all(p)
    .await
    .unwrap();
    let row = |n: &str, k: &str, i: &str, v: [i64; 5]| -> Row { (n.to_string(), k.to_string(), i.to_string(), v[0], v[1], v[2], v[3], v[4]) };
    assert_eq!(
        rows,
        vec![
            row("n1", "user", "anytls-1", [320, 2080, 320, 2080, 1000]),
            row("n1", "user", "anytls-9", [480, 720, 960, 1440, 500]),
            row("n2", "relay", "anytls-9", [600, 900, 1200, 1800, 0]),
        ]
    );

    // 给 Grafana 的指标：用户的实测累计（直连/落地 + 分到的中转）、不含管理员
    let text = pulse_panel::metrics::render(&app.state, Utc::now()).await.unwrap();
    for line in [
        "pulse_user_nic_bytes_total{user=\"alice\",part=\"own\",dir=\"up\"} 800",
        "pulse_user_nic_bytes_total{user=\"alice\",part=\"relay\",dir=\"down\"} 900",
        "pulse_user_nic_bytes_total{user=\"bob\",part=\"relay\",dir=\"up\"} 250",
        "pulse_user_node_bytes_total{user=\"alice\",node=\"landing\",dir=\"up\"} 800",
        "pulse_user_node_bytes_total{user=\"alice\",node=\"relay\",dir=\"down\"} 900",
        "pulse_user_payload_bytes_total{user=\"alice\"} 1500",
        "pulse_users{status=\"active\"} 2",
        "pulse_node_connected{node=\"landing\"} 0",
    ] {
        assert!(text.lines().any(|l| l == line), "缺 {line}\n{text}");
    }
    assert!(!text.contains("user=\"admin\""), "管理员不在指标里");

    // 删用户连同账本
    let alice_id: String = sqlx::query_scalar("SELECT id FROM users WHERE username = 'alice'").fetch_one(p).await.unwrap();
    assert_eq!(app.call(axum::http::Method::DELETE, &format!("/v1/users/{alice_id}"), None).await.0, StatusCode::OK);
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM usage_daily WHERE user_id = $1").bind(&alice_id).fetch_one(p).await.unwrap();
    assert_eq!(left, 0);
}
