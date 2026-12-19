//! 黑盒测试：启动真实的 pulse-node 程序，连一个假面板。证书用面板现有 Go 代码签发的那套，
//! 确认线上节点手里的证书能直接用。

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;

use pulse_api::config::{Access, Inbound, Listener, ListenerKind, NodeConfig, NodeLimits, Protocol, User, UserLimits};
use pulse_api::wire::{Answer, Call, NodeMessage, PanelMessage, Reply, Request, StreamItem};
use pulse_link::frame::{FrameReader, FrameWriter};
use pulse_link::tls::{Identity, certs_from_pem, common_name, server_config};
use tokio::io::{ReadHalf, WriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

const T: Duration = Duration::from_secs(10);
const NODE_ID: &str = "164773929058045952";

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../link/tests/fixtures/go-node-ca").join(name)
}

/// 测试结束时结束节点进程。
struct NodeProcess(Child);

impl Drop for NodeProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl NodeProcess {
    fn start(dir: &Path, panel_port: u16) -> Self {
        let child = Command::new(env!("CARGO_BIN_EXE_pulse-node"))
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("RUST_LOG", "info")
            .env("PULSE_NODE_ID", NODE_ID)
            .env("PULSE_NODE_PANEL_ADDR", format!("127.0.0.1:{panel_port}"))
            .env("PULSE_NODE_CLIENT_CERT_FILE", dir.join("node_cert.pem"))
            .env("PULSE_NODE_CLIENT_KEY_FILE", dir.join("node_key.pem"))
            .env("PULSE_NODE_PANEL_CA_FILE", dir.join("node_ca.pem"))
            .env("PULSE_NODE_METRICS_ADDR", "off")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Self(child)
    }

    /// 发 SIGTERM，等它自己退出。
    fn terminate(mut self) -> ExitStatus {
        let ok = Command::new("kill").args(["-TERM", &self.0.id().to_string()]).status().unwrap().success();
        assert!(ok);
        for _ in 0..50 {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("节点收到 SIGTERM 后 5 秒内没有退出");
    }
}

fn state_dir() -> PathBuf {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("pulse-node-it-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(fixture("node.pem"), dir.join("node_cert.pem")).unwrap();
    std::fs::copy(fixture("node.key"), dir.join("node_key.pem")).unwrap();
    std::fs::copy(fixture("ca.pem"), dir.join("node_ca.pem")).unwrap();
    dir
}

struct Panel {
    listener: TcpListener,
    tls: TlsAcceptor,
}

struct Session {
    rx: FrameReader<ReadHalf<TlsStream<TcpStream>>>,
    tx: FrameWriter<WriteHalf<TlsStream<TcpStream>>>,
}

impl Panel {
    async fn new() -> Self {
        let ca = certs_from_pem(&std::fs::read(fixture("ca.pem")).unwrap(), "ca").unwrap();
        let me = Identity::from_pem(&std::fs::read(fixture("server.pem")).unwrap(), &std::fs::read(fixture("server.key")).unwrap()).unwrap();
        let cfg: Arc<_> = server_config(&ca, me).unwrap();
        Self { listener: TcpListener::bind("127.0.0.1:0").await.unwrap(), tls: TlsAcceptor::from(cfg) }
    }

    fn port(&self) -> u16 {
        self.listener.local_addr().unwrap().port()
    }

    /// 等节点连上，核对证书里的节点 ID，返回会话和它发来的 Hello 里的配置版本。
    async fn accept(&self) -> (Session, u64) {
        let (tcp, _) = timeout(T, self.listener.accept()).await.expect("节点没有连上来").unwrap();
        let tls = timeout(T, self.tls.accept(tcp)).await.unwrap().unwrap();
        let cert = tls.get_ref().1.peer_certificates().unwrap()[0].clone();
        assert_eq!(common_name(&cert).as_deref(), Some(NODE_ID));
        assert_eq!(tls.get_ref().1.alpn_protocol(), Some(pulse_link::tls::ALPN));
        let (r, w) = tokio::io::split(tls);
        let mut s = Session { rx: FrameReader::new(r), tx: FrameWriter::new(w) };
        match s.next().await {
            NodeMessage::Hello(h) => {
                assert_eq!(h.protocol, pulse_api::wire::PROTOCOL);
                (s, h.revision)
            }
            other => panic!("第一条消息应是 Hello: {other:?}"),
        }
    }
}

impl Session {
    async fn next(&mut self) -> NodeMessage {
        timeout(T, self.rx.read()).await.expect("等节点消息超时").unwrap().expect("节点断开了连接")
    }

    async fn send(&mut self, msg: &PanelMessage) {
        self.tx.write(msg).await.unwrap();
    }

    /// 发请求，收集中间推送，直到这个请求的答复。期间节点的其他消息（用量、访问记录）跳过。
    async fn call(&mut self, id: u64, call: Call) -> (Result<Answer, String>, Vec<StreamItem>) {
        self.send(&PanelMessage::Request(Request { id, call })).await;
        let mut items = Vec::new();
        loop {
            match self.next().await {
                NodeMessage::Reply(Reply { id: rid, result }) if rid == id => return (result, items),
                NodeMessage::Item(i) if i.id == id => items.push(i.item),
                _ => {}
            }
        }
    }
}

fn ss_config(revision: u64, port: u16) -> NodeConfig {
    NodeConfig {
        revision,
        listeners: vec![Listener {
            tag: "ss".into(),
            port,
            bind: Some("127.0.0.1".parse().unwrap()),
            trusted_proxies: vec![],
            forwarders: vec![],
            kind: ListenerKind::Shadowsocks { inbound: "ss-in".into(), relayed: vec![] },
        }],
        inbounds: vec![Inbound {
            tag: "ss-in".into(),
            protocol: Protocol::Shadowsocks { method: "2022-blake3-aes-128-gcm".into(), key: "AQEBAQEBAQEBAQEBAQEBAQ==".into() },
            weight: 1.0,
            user_speed: None,
            user_burst: None,
        }],
        users: vec![User {
            name: "alice".into(),
            limits: UserLimits::default(),
            access: vec![Access { inbound: "ss-in".into(), secret: "CgoKCgoKCgoKCgoKCgoKCg==".into() }],
        }],
        limits: NodeLimits::default(),
        certificates: vec![],
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

async fn port_open(port: u16) -> bool {
    for _ in 0..50 {
        if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

#[tokio::test]
async fn node_serves_applies_reconnects_and_restores() {
    let dir = state_dir();
    let panel = Panel::new().await;
    let ss_port = free_port();
    let node = NodeProcess::start(&dir, panel.port());

    // 首次连上：没有配置
    let (mut s, revision) = panel.accept().await;
    assert_eq!(revision, 0);

    // 下发配置：生效、开始监听、保存到本地
    let (r, _) = s.call(1, Call::Apply(Box::new(ss_config(7, ss_port)))).await;
    match r {
        Ok(Answer::Applied(a)) => assert_eq!(a.revision, 7),
        other => panic!("{other:?}"),
    }
    assert!(port_open(ss_port).await, "配置生效后端口应在监听");
    assert!(dir.join("node-config.json").exists());

    // 新配置的端口被别的程序占着：整份拒绝，原配置继续服务
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let (r, _) = s.call(2, Call::Apply(Box::new(ss_config(8, taken.local_addr().unwrap().port())))).await;
    assert!(r.is_err(), "端口被占用时应拒绝: {r:?}");
    assert!(port_open_once(ss_port).await, "原配置应继续服务");

    // 心跳
    s.send(&PanelMessage::Ping { nonce: 42 }).await;
    loop {
        if let NodeMessage::Pong { nonce } = s.next().await {
            assert_eq!(nonce, 42);
            break;
        }
    }

    // 状态
    let (r, _) = s.call(3, Call::Status).await;
    let Ok(Answer::Status(st)) = r else { panic!("{r:?}") };
    assert_eq!(st.revision, 7);
    assert!(st.last_apply_error.is_some(), "应记下最近一次失败的原因");
    assert_eq!(st.listeners.iter().map(|l| l.port).collect::<Vec<_>>(), vec![ss_port]);

    // 日志：先发最近几行，再答复完成
    let (r, items) = s.call(4, Call::Logs { lines: 100, follow: false }).await;
    assert!(matches!(r, Ok(Answer::Done)), "{r:?}");
    let lines: Vec<&str> = items.iter().map(|StreamItem::Log { line }| line.as_str()).collect();
    assert!(lines.iter().any(|l| l.contains("配置已生效")), "{lines:?}");

    // 踢人：没有连接时返回空列表
    let (r, _) = s.call(5, Call::Kick { users: vec!["alice".into()] }).await;
    assert!(matches!(r, Ok(Answer::Kicked { users }) if users.is_empty()));

    // 面板断开：节点很快重连，Hello 带着当前配置版本
    drop(s);
    let (s, revision) = panel.accept().await;
    assert_eq!(revision, 7);
    drop(s);

    // 进程被杀后重启：连上面板之前就按本地配置开始服务
    drop(node);
    assert!(!port_open_once(ss_port).await, "进程结束后端口应关闭");
    let quiet = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let node = NodeProcess::start(&dir, quiet.local_addr().unwrap().port());
    assert!(port_open(ss_port).await, "重启后应按本地保存的配置服务");

    // SIGTERM 正常退出
    let status = node.terminate();
    assert!(status.success(), "{status:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

async fn port_open_once(port: u16) -> bool {
    TcpStream::connect(("127.0.0.1", port)).await.is_ok()
}
