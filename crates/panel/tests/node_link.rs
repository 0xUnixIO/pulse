//! 节点长连接：注册换证书、连上后下发配置、用量记账、访问记录入库、请求与答复、数据变动后重新下发、断开。
//! 节点一侧按线路协议手写（真实节点程序另有一份对着假面板的测试，两边对的是同一套消息定义）。

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::TestApp;
use pulse_api::report::{AccessBatch, AccessRecord, AccountUsage, Network, Outcome, Usage};
use pulse_api::wire::{self, Answer, ApplyReport, Call, Hello, NodeMessage, PanelMessage, Reply, Request, Status, UsageReport};
use pulse_link::frame::{FrameReader, FrameWriter};
use pulse_link::tls::{Identity, certs_from_pem, client_config};
use pulse_panel::ca::NodeCa;
use pulse_panel::domain::users::{NewUser, create};
use rcgen::{CertificateParams, DnType, KeyPair};
use serde_json::json;
use tokio::io::{ReadHalf, WriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio_rustls::client::TlsStream;
use tokio_util::sync::CancellationToken;

const T: Duration = Duration::from_secs(10);

struct FakeNode {
    rd: FrameReader<ReadHalf<TlsStream<TcpStream>>>,
    wr: FrameWriter<WriteHalf<TlsStream<TcpStream>>>,
}

impl FakeNode {
    async fn connect(addr: SocketAddr, ca_pem: &str, cert_pem: &str, key_pem: &str, revision: u64) -> Self {
        let ca = certs_from_pem(ca_pem.as_bytes(), "ca").unwrap();
        let cfg = client_config(&ca, Identity::from_pem(cert_pem.as_bytes(), key_pem.as_bytes()).unwrap()).unwrap();
        let tcp = TcpStream::connect(addr).await.unwrap();
        let name = rustls::pki_types::ServerName::try_from("127.0.0.1").unwrap();
        let tls = tokio_rustls::TlsConnector::from(cfg).connect(name, tcp).await.unwrap();
        let (rd, wr) = tokio::io::split(tls);
        let mut n = Self { rd: FrameReader::new(rd), wr: FrameWriter::new(wr) };
        let hello =
            Hello { protocol: wire::PROTOCOL, version: "9.9.9".into(), started_at: 1, revision, hostname: "test".into(), target: "x86_64-linux".into() };
        n.send(NodeMessage::Hello(hello)).await;
        n
    }

    async fn send(&mut self, m: NodeMessage) {
        self.wr.write(&m).await.unwrap();
    }

    /// 下一条非 ping 消息（ping 顺手答掉）。
    async fn recv(&mut self) -> PanelMessage {
        loop {
            let m = timeout(T, self.rd.read::<PanelMessage>()).await.expect("等面板消息超时").unwrap().expect("面板断开了");
            match m {
                PanelMessage::Ping { nonce } => self.send(NodeMessage::Pong { nonce }).await,
                m => return m,
            }
        }
    }

    async fn expect_request(&mut self) -> Request {
        match self.recv().await {
            PanelMessage::Request(r) => r,
            other => panic!("期望请求，收到 {other:?}"),
        }
    }

    async fn reply(&mut self, id: u64, result: Result<Answer, String>) {
        self.send(NodeMessage::Reply(Reply { id, result })).await;
    }

    /// 等一份下发并确认生效，返回其中的配置。
    async fn expect_apply(&mut self) -> pulse_api::config::NodeConfig {
        let req = self.expect_request().await;
        let Call::Apply(cfg) = req.call else { panic!("期望下发配置，收到 {:?}", req.call) };
        self.reply(req.id, Ok(Answer::Applied(ApplyReport { revision: cfg.revision, warnings: vec![] }))).await;
        *cfg
    }
}

async fn eventually<F: AsyncFn() -> bool>(what: &str, f: F) {
    for _ in 0..100 {
        if f().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("等不到：{what}");
}

#[tokio::test]
async fn enroll_connect_push_account_and_disconnect() {
    let _ = tracing_subscriber::fmt().with_test_writer().with_env_filter("pulse_panel=debug").try_init();
    let app = TestApp::new().await.admin().await;
    let dir = std::env::temp_dir().join(format!("pulse-link-it-{}", pulse_panel::ids::next()));
    let ca = NodeCa::load_or_create(&dir.join("ca.pem"), &dir.join("ca.key")).unwrap();
    let ca_pem = ca.cert_pem().to_string();
    app.state.hub.init(ca).unwrap();
    let db = &app.db.pool;
    sqlx::raw_sql(
        "INSERT INTO nodes (id, name, address) VALUES ('n1', 'n1', '203.0.113.1');
         INSERT INTO inbounds (id, node_id, protocol, tag, port, traffic_rate) VALUES ('ib1', 'n1', 'anytls', 'anytls-1', 41001, 1);",
    )
    .execute(db)
    .await
    .unwrap();
    let alice = create(db, NewUser { username: "alice".into(), ..Default::default() }).await.unwrap();
    sqlx::query("INSERT INTO user_inbounds (id, user_id, inbound_id) VALUES ('ui1', $1, 'ib1')").bind(&alice.id).execute(db).await.unwrap();

    // 注册：错误的令牌、节点不对都不行；用过一次的令牌不能再用
    let key = KeyPair::generate().unwrap();
    let mut req = CertificateParams::default();
    req.distinguished_name.push(DnType::CommonName, "n1");
    let csr = req.serialize_request(&key).unwrap().pem().unwrap();
    sqlx::query("INSERT INTO enroll_tokens (token, node_id, expires_at) VALUES ('tok', 'n1', now() + interval '1 hour')").execute(db).await.unwrap();
    let enroll = |node: &str, token: &str| json!({"node_id": node, "csr_pem": csr, "enroll_token": token});
    let (s, v) = app.call(Method::POST, "/v1/node-enroll", Some(enroll("n1", "nope"))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::UNAUTHORIZED, Some("invalid or expired token")));
    let (s, _) = app.call(Method::POST, "/v1/node-enroll", Some(enroll("n2", "tok"))).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "别的节点不能用这个令牌");
    let (s, v) = app.call(Method::POST, "/v1/node-enroll", Some(json!({"node_id": "n1", "csr_pem": "junk", "enroll_token": "tok"}))).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid csr")));
    let (s, v) = app.call(Method::POST, "/v1/node-enroll", Some(enroll("n1", "tok"))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["ca_cert_pem"].as_str(), Some(ca_pem.as_str()));
    let cert_pem = v["cert_pem"].as_str().unwrap().to_string();
    let (s, _) = app.call(Method::POST, "/v1/node-enroll", Some(enroll("n1", "tok"))).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "令牌只能用一次");

    // 面板监听：网页和节点同一个端口
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = CancellationToken::new();
    let _stop = stop.clone().drop_guard();
    pulse_panel::hub::start(&app.state, &stop);
    let handler = pulse_panel::hub::handler(&app.state).unwrap();
    tokio::spawn(pulse_panel::server::serve(listener, app.router.clone(), Some(handler), stop.clone()));

    let mut node = FakeNode::connect(addr, &ca_pem, &cert_pem, &key.serialize_pem(), 0).await;
    // 刚连上就下发
    let cfg = node.expect_apply().await;
    assert!(cfg.revision > 0);
    assert_eq!(cfg.users.iter().map(|u| u.name.as_str()).collect::<Vec<_>>(), vec!["alice"]);
    let (_, node_json) = app.get("/v1/nodes/n1").await;
    assert_eq!(node_json["online"], json!(true));

    // 用量记账
    let usage = |seq, up| {
        NodeMessage::Usage(UsageReport {
            seq,
            usage: Usage {
                started_at: 1,
                revision: cfg.revision,
                accounts: vec![AccountUsage {
                    user: "alice".into(),
                    inbound: "anytls-1".into(),
                    up,
                    down: 0,
                    connections: 2,
                    sources: vec!["198.51.100.7".parse().unwrap()],
                    nic: Default::default(),
                }],
                ..Default::default()
            },
        })
    };
    node.send(usage(1, 1000)).await;
    eventually("用量入账", async || {
        // 这里的报告没有网卡实测：按代理数据 1000 × 倍率 1 入账
        sqlx::query_scalar::<_, i64>("SELECT COALESCE(SUM(billed_up), 0)::int8 FROM usage_daily d JOIN users u ON u.id = d.user_id WHERE u.username = 'alice'")
            .fetch_one(db)
            .await
            .unwrap()
            == 1000
    })
    .await;

    // 访问记录入库后确认
    let rec = AccessRecord {
        seq: 7,
        time: 1_766_000_000_000,
        inbound: "anytls-1".into(),
        user: "alice".into(),
        network: Network::Tcp,
        source: "198.51.100.7:5555".parse().unwrap(),
        destination: "example.com:443".into(),
        remote: Some("93.184.215.14".parse().unwrap()),
        outcome: Outcome::Ok,
    };
    node.send(NodeMessage::Access(AccessBatch { records: vec![rec], next: 8, missed: 0 })).await;
    assert_eq!(node.recv().await, PanelMessage::AccessAck { next: 8 });
    let row: (String, String, String, String, String, String, String) =
        sqlx::query_as("SELECT username, source_ip, network, destination, remote_ip, outcome, protocol FROM access_logs WHERE node_id = 'n1'")
            .fetch_one(db)
            .await
            .unwrap();
    assert_eq!(row, ("alice".into(), "198.51.100.7".into(), "tcp".into(), "example.com:443".into(), "93.184.215.14".into(), "direct".into(), "anytls".into()));

    // 网页上的操作经长连接问节点
    let status = {
        let state = app.state.clone();
        tokio::spawn(async move { state.hub.call("n1", Call::Status, T).await })
    };
    let req = node.expect_request().await;
    assert_eq!(req.call, Call::Status);
    node.reply(req.id, Ok(Answer::Status(Box::new(Status { version: "9.9.9".into(), revision: cfg.revision, ..Default::default() })))).await;
    assert!(matches!(status.await.unwrap(), Ok(Answer::Status(_))));
    // 节点报错原样带回
    let failing = {
        let state = app.state.clone();
        tokio::spawn(async move { state.hub.call("n1", Call::Usage, T).await })
    };
    let req = node.expect_request().await;
    node.reply(req.id, Err("坏了".into())).await;
    assert_eq!(failing.await.unwrap().unwrap_err().to_string(), "坏了");

    // 改了数据：只有内容变了才重新下发
    let (s, _) = app.call(Method::PUT, &format!("/v1/users/{}", alice.id), Some(json!({"status": "disabled"}))).await;
    assert_eq!(s, StatusCode::OK);
    let cfg2 = node.expect_apply().await;
    assert!(cfg2.revision > cfg.revision);
    assert!(cfg2.users.is_empty(), "停用的用户不下发");
    app.state.nodes_changed();
    // 没有变化就不该再收到下发：发个 Status 请求看看下一条是不是它
    let probe = {
        let state = app.state.clone();
        tokio::spawn(async move { state.hub.call("n1", Call::Status, T).await })
    };
    tokio::time::sleep(Duration::from_millis(600)).await;
    let req = node.expect_request().await;
    assert_eq!(req.call, Call::Status, "内容没变不该重新下发");
    node.reply(req.id, Ok(Answer::Status(Box::default()))).await;
    probe.await.unwrap().unwrap();

    // 管理员要求重新下发
    let (s, v) = app.call(Method::POST, "/v1/system/nodes/apply", Some(json!({}))).await;
    assert_eq!((s, v["nodes"].as_u64()), (StatusCode::OK, Some(1)));
    let cfg3 = node.expect_apply().await;
    assert!(cfg3.revision > cfg2.revision);

    // 断开后离线，在线人数清零
    drop(node);
    eventually("节点离线", async || !app.state.hub.is_online("n1")).await;
    let err = app.state.hub.call("n1", Call::Status, T).await.unwrap_err();
    assert_eq!(err.to_string(), "节点不在线");

    // 离线期间改了数据，重连时补发
    let (s, _) = app.call(Method::PUT, &format!("/v1/users/{}", alice.id), Some(json!({"status": "active"}))).await;
    assert_eq!(s, StatusCode::OK);
    let mut node = FakeNode::connect(addr, &ca_pem, &cert_pem, &key.serialize_pem(), cfg3.revision).await;
    let cfg4 = node.expect_apply().await;
    assert!(cfg4.users.iter().any(|u| u.name == "alice"), "重新启用后又下发了");
    drop(node);
    // 重连：节点报的版本与面板记录一致、内容没变时不重复下发
    eventually("节点离线", async || !app.state.hub.is_online("n1")).await;
    let mut node = FakeNode::connect(addr, &ca_pem, &cert_pem, &key.serialize_pem(), cfg4.revision).await;
    let probe = {
        let state = app.state.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            state.hub.call("n1", Call::Status, T).await
        })
    };
    let req = node.expect_request().await;
    assert_eq!(req.call, Call::Status, "版本一致时重连不该重新下发");
    node.reply(req.id, Ok(Answer::Status(Box::default()))).await;
    probe.await.unwrap().unwrap();

    // 用量跨过额度、开了自动开始下一期：入账后立即开始，节点收到满额的新余量，用户不掉线
    let expire = chrono::Utc::now() + chrono::Duration::days(90);
    sqlx::query("UPDATE users SET traffic_limit_bytes = 1500, auto_traffic_reset = TRUE, expire_at = $2 WHERE id = $1")
        .bind(&alice.id)
        .bind(pulse_panel::time::format(expire))
        .execute(db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO user_periods (user_id, traffic_bytes, days) VALUES ($1, 1500, 30)").bind(&alice.id).execute(db).await.unwrap();
    node.send(usage(2, 2000)).await;
    let cfg5 = node.expect_apply().await;
    assert_eq!(cfg5.users.iter().map(|u| (u.name.as_str(), u.limits.budget)).collect::<Vec<_>>(), [("alice", Some(1500))]);
    let u = pulse_panel::model::User::get(db, &alice.id).await.unwrap().unwrap();
    assert_eq!(u.used_bytes, 0);
    assert!((chrono::Utc::now() + chrono::Duration::days(30) - u.expire_at.unwrap()).num_seconds().abs() <= 5);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn unknown_or_untrusted_nodes_are_refused() {
    let app = TestApp::new().await;
    let dir = std::env::temp_dir().join(format!("pulse-link-it-{}", pulse_panel::ids::next()));
    let ca = NodeCa::load_or_create(&dir.join("ca.pem"), &dir.join("ca.key")).unwrap();
    let ca_pem = ca.cert_pem().to_string();
    // 已经删掉的节点拿着有效证书
    let key = KeyPair::generate().unwrap();
    let mut req = CertificateParams::default();
    req.distinguished_name.push(DnType::CommonName, "gone");
    let cert = ca.sign_node_csr(&req.serialize_request(&key).unwrap().pem().unwrap(), "gone").unwrap();
    app.state.hub.init(ca).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = CancellationToken::new();
    let _stop = stop.clone().drop_guard();
    let handler = pulse_panel::hub::handler(&app.state).unwrap();
    tokio::spawn(pulse_panel::server::serve(listener, app.router.clone(), Some(handler), stop.clone()));

    let mut node = FakeNode::connect(addr, &ca_pem, &cert, &key.serialize_pem(), 0).await;
    let r = timeout(T, node.rd.read::<PanelMessage>()).await.unwrap();
    assert!(matches!(r, Ok(None) | Err(_)), "不存在的节点应被断开: {r:?}");
    assert!(!app.state.hub.is_online("gone"));

    // 别的 CA 签的证书握手就失败
    let other_dir = dir.join("other");
    let other = NodeCa::load_or_create(&other_dir.join("ca.pem"), &other_dir.join("ca.key")).unwrap();
    let forged = other.sign_node_csr(&req.serialize_request(&key).unwrap().pem().unwrap(), "n1").unwrap();
    let cfg = client_config(&certs_from_pem(ca_pem.as_bytes(), "ca").unwrap(), Identity::from_pem(forged.as_bytes(), key.serialize_pem().as_bytes()).unwrap())
        .unwrap();
    let tcp = TcpStream::connect(addr).await.unwrap();
    let name = rustls::pki_types::ServerName::try_from("127.0.0.1").unwrap();
    let tls = tokio_rustls::TlsConnector::from(cfg).connect(name, tcp).await;
    // TLS 1.3 客户端证书被拒可能在握手后第一次读时才暴露
    if let Ok(tls) = tls {
        let (rd, _wr) = tokio::io::split(tls);
        let r = timeout(T, FrameReader::new(rd).read::<PanelMessage>()).await.unwrap();
        assert!(r.is_err() || matches!(r, Ok(None)), "伪造的证书不该被接受");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
