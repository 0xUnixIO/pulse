//! 端到端测试：真实监听端口，用客户端协议连进来，验证转发、计量、限制和热更新。

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use pulse_api::config::*;
use pulse_api::report::Outcome;
use pulse_core::{Core, CoreOptions, EgressOptions};
use rustls::pki_types::{CertificateDer, ServerName};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

const SNI: &str = "a.test";
const T: Duration = Duration::from_secs(5);

struct Env {
    core: Core,
    cert: CertificateDer<'static>,
}

/// 所有测试共用一张自签证书，配置里带上它。
fn test_cert() -> &'static (String, String, CertificateDer<'static>) {
    static CERT: std::sync::OnceLock<(String, String, CertificateDer<'static>)> = std::sync::OnceLock::new();
    CERT.get_or_init(|| {
        let c = rcgen::generate_simple_self_signed(vec![SNI.to_string(), "p.test".to_string()]).unwrap();
        (c.cert.pem(), c.signing_key.serialize_pem(), c.cert.der().clone())
    })
}

fn certificates() -> Vec<Certificate> {
    let (chain, key, _) = test_cert();
    vec![Certificate { names: vec![SNI.into(), "p.test".into()], chain: chain.clone(), key: key.clone() }]
}

fn env(block_private: bool) -> Env {
    let opts = CoreOptions { egress: EgressOptions { block_private, ..Default::default() }, ..Default::default() };
    Env { core: Core::new(opts), cert: test_cert().2.clone() }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn localhost() -> Option<std::net::IpAddr> {
    Some("127.0.0.1".parse().unwrap())
}

fn anytls_config(port: u16, users: &[(&str, &str)]) -> NodeConfig {
    NodeConfig {
        revision: 1,
        listeners: vec![Listener {
            tag: "entry".into(),
            port,
            bind: localhost(),
            trusted_proxies: vec!["127.0.0.2/32".parse().unwrap()],
            forwarders: vec![],
            kind: ListenerKind::Tls { routes: vec![Route { sni: vec![SNI.into()], action: Action::Anytls { inbound: "at".into() } }], default: None },
        }],
        inbounds: vec![Inbound { tag: "at".into(), protocol: Protocol::Anytls { padding: None }, weight: 1.0, user_speed: None, user_burst: None }],
        users: users
            .iter()
            .map(|(name, pw)| User {
                name: name.to_string(),
                limits: UserLimits::default(),
                access: vec![Access { inbound: "at".into(), secret: pw.to_string() }],
            })
            .collect(),
        limits: NodeLimits::default(),
        certificates: certificates(),
    }
}

async fn tls_connect(env: &Env, port: u16, sni: &str) -> TlsStream<TcpStream> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(env.cert.clone()).unwrap();
    let cfg = client_builder().with_root_certificates(roots).with_no_client_auth();
    let tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    TlsConnector::from(Arc::new(cfg)).connect(ServerName::try_from(sni.to_string()).unwrap(), tcp).await.unwrap()
}

fn client_builder() -> rustls::ConfigBuilder<rustls::ClientConfig, rustls::WantsVerifier> {
    rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider())).with_safe_default_protocol_versions().unwrap()
}

fn frame(cmd: u8, sid: u32, data: &[u8]) -> Vec<u8> {
    let mut f = vec![cmd];
    f.extend(sid.to_be_bytes());
    f.extend((data.len() as u16).to_be_bytes());
    f.extend(data);
    f
}

fn socks_addr(a: SocketAddr) -> Vec<u8> {
    let mut v = Vec::new();
    match a {
        SocketAddr::V4(x) => {
            v.push(1);
            v.extend(x.ip().octets());
        }
        SocketAddr::V6(x) => {
            v.push(4);
            v.extend(x.ip().octets());
        }
    }
    v.extend(a.port().to_be_bytes());
    v
}

async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> (u8, u32, Vec<u8>) {
    let mut h = [0u8; 7];
    timeout(T, r.read_exact(&mut h)).await.expect("等帧超时").unwrap();
    let mut d = vec![0u8; u16::from_be_bytes([h[5], h[6]]) as usize];
    timeout(T, r.read_exact(&mut d)).await.expect("等帧内容超时").unwrap();
    (h[0], u32::from_be_bytes([h[1], h[2], h[3], h[4]]), d)
}

/// 跳过服务端的设置和填充方案帧。
async fn next_stream_frame<R: AsyncRead + Unpin>(r: &mut R) -> (u8, u32, Vec<u8>) {
    loop {
        let f = read_frame(r).await;
        if f.0 != 6 && f.0 != 10 {
            return f;
        }
    }
}

/// AnyTLS 客户端：认证、发设置。
async fn anytls_login(env: &Env, port: u16, password: &str) -> TlsStream<TcpStream> {
    let mut c = tls_connect(env, port, SNI).await;
    let mut hello = Sha256::digest(password.as_bytes()).to_vec();
    hello.extend([0, 3, 0xaa, 0xbb, 0xcc]); // 3 字节填充
    hello.extend(frame(4, 0, b"v=2\nclient=pulse-test/1.0"));
    c.write_all(&hello).await.unwrap();
    c
}

async fn echo_tcp() -> SocketAddr {
    let ln = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = ln.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = ln.accept().await else { return };
            tokio::spawn(async move {
                let (mut r, mut w) = s.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
            });
        }
    });
    addr
}

async fn echo_udp() -> SocketAddr {
    let s = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = s.local_addr().unwrap();
    tokio::spawn(async move {
        let mut b = vec![0u8; 65536];
        loop {
            let Ok((n, from)) = s.recv_from(&mut b).await else { return };
            let _ = s.send_to(&b[..n], from).await;
        }
    });
    addr
}

/// 打开一个流并等到服务端确认，返回 SYNACK 携带的错误（空表示成功）。
async fn open_stream<S: AsyncRead + AsyncWrite + Unpin>(c: &mut S, sid: u32, target: &[u8], payload: &[u8]) -> String {
    let mut data = target.to_vec();
    data.extend(payload);
    c.write_all(&[frame(1, sid, b""), frame(2, sid, &data)].concat()).await.unwrap();
    // 跳过之前的流留下的帧（比如被拒的流随后发来的 FIN）
    let (cmd, id, d) = loop {
        let f = next_stream_frame(c).await;
        if f.1 == sid {
            break f;
        }
    };
    assert_eq!((cmd, id), (7, sid), "应先收到 SYNACK");
    String::from_utf8(d).unwrap()
}

#[tokio::test]
async fn anytls_tcp_relay_metering_and_access_log() {
    let env = env(false);
    let port = free_port();
    env.core.apply(&anytls_config(port, &[("alice", "pw-a"), ("bob", "pw-b")])).unwrap();
    let echo = echo_tcp().await;

    let mut c = anytls_login(&env, port, "pw-a").await;
    assert_eq!(open_stream(&mut c, 1, &socks_addr(echo), b"hello").await, "");
    assert_eq!(next_stream_frame(&mut c).await, (2, 1, b"hello".to_vec()));
    // 同一连接上再开一个流
    assert_eq!(open_stream(&mut c, 2, &socks_addr(echo), b"again!").await, "");
    assert_eq!(next_stream_frame(&mut c).await, (2, 2, b"again!".to_vec()));

    let usage = env.core.usage();
    let a = usage.accounts.iter().find(|a| a.user == "alice").unwrap();
    assert_eq!((a.inbound.as_str(), a.up, a.down, a.connections), ("at", 11, 11, 2));
    assert_eq!(a.sources, vec!["127.0.0.1".parse::<std::net::IpAddr>().unwrap()]);
    let log = env.core.access_records(0, 10);
    assert_eq!(log.records.len(), 2);
    assert_eq!(log.records[0].destination, echo.to_string());
    assert_eq!(log.records[0].outcome, Outcome::Ok);

    // 客户端关闭流后计数归还
    c.write_all(&frame(3, 1, b"")).await.unwrap();
    c.write_all(&frame(3, 2, b"")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let a = env.core.usage().accounts.into_iter().find(|a| a.user == "alice").unwrap();
    assert_eq!(a.connections, 0);
}

#[tokio::test]
async fn anytls_udp_over_tcp() {
    let env = env(false);
    let port = free_port();
    env.core.apply(&anytls_config(port, &[("alice", "pw-a")])).unwrap();
    let echo = echo_udp().await;

    let mut c = anytls_login(&env, port, "pw-a").await;
    let magic = {
        let name = b"sp.v2.udp-over-tcp.arpa";
        let mut v = vec![3, name.len() as u8];
        v.extend(name);
        v.extend([0, 0]);
        v
    };
    // v2 请求：connect 模式 + 固定目标；然后一个包：长度 + 负载
    let mut req = vec![1];
    req.extend(socks_addr(echo));
    req.extend(4u16.to_be_bytes());
    req.extend(b"ping");
    assert_eq!(open_stream(&mut c, 1, &magic, &req).await, "");
    let (cmd, _, d) = next_stream_frame(&mut c).await;
    assert_eq!((cmd, d), (2, [&4u16.to_be_bytes()[..], b"ping"].concat()));
}

#[tokio::test]
async fn wrong_password_gets_a_web_page() {
    let env = env(false);
    let port = free_port();
    env.core.apply(&anytls_config(port, &[("alice", "pw-a")])).unwrap();

    let mut c = tls_connect(&env, port, SNI).await;
    c.write_all(b"GET / HTTP/1.1\r\nHost: a.test\r\nConnection: close\r\n\r\n").await.unwrap();
    let mut resp = String::new();
    timeout(T, c.read_to_string(&mut resp)).await.unwrap().ok();
    assert!(resp.starts_with("HTTP/1.1 404"), "{resp}");
    assert!(resp.contains("nginx"));

    // 34 字节随机数据（像一个错误的密码哈希）之后再发 HTTP，同样当网站处理
    let mut c = tls_connect(&env, port, SNI).await;
    let mut junk = vec![7u8; 34];
    junk.extend(b"GET / HTTP/1.1\r\n\r\n");
    c.write_all(&junk).await.unwrap();
    let mut b = [0u8; 12];
    let r = timeout(T, c.read_exact(&mut b)).await.unwrap();
    assert!(r.is_err() || b.starts_with(b"HTTP/1.1 400"), "{:?}", String::from_utf8_lossy(&b));
}

#[tokio::test]
async fn private_destinations_are_refused() {
    let env = env(true);
    let port = free_port();
    env.core.apply(&anytls_config(port, &[("alice", "pw-a")])).unwrap();
    let echo = echo_tcp().await;

    let mut c = anytls_login(&env, port, "pw-a").await;
    let err = open_stream(&mut c, 1, &socks_addr(echo), b"x").await;
    assert!(!err.is_empty(), "连本机回环地址必须被拒");
    let mut by_name = vec![3, 9];
    by_name.extend(b"localhost");
    by_name.extend(echo.port().to_be_bytes());
    assert!(!open_stream(&mut c, 3, &by_name, b"x").await.is_empty());
    let log = env.core.access_records(0, 10);
    assert!(log.records.iter().all(|r| r.outcome == Outcome::Blocked), "{:?}", log.records);
}

#[tokio::test]
async fn config_update_keeps_unaffected_connections() {
    let env = env(false);
    let port = free_port();
    env.core.apply(&anytls_config(port, &[("alice", "pw-a"), ("bob", "pw-b")])).unwrap();
    let echo = echo_tcp().await;

    let mut alice = anytls_login(&env, port, "pw-a").await;
    assert_eq!(open_stream(&mut alice, 1, &socks_addr(echo), b"1").await, "");
    next_stream_frame(&mut alice).await;
    let mut bob = anytls_login(&env, port, "pw-b").await;
    assert_eq!(open_stream(&mut bob, 1, &socks_addr(echo), b"1").await, "");
    next_stream_frame(&mut bob).await;

    // 新增用户、删掉 bob：alice 的连接不受影响，bob 的连接立即断开
    let mut cfg = anytls_config(port, &[("alice", "pw-a"), ("carol", "pw-c")]);
    cfg.revision = 2;
    env.core.apply(&cfg).unwrap();
    alice.write_all(&frame(2, 1, b"still here")).await.unwrap();
    assert_eq!(next_stream_frame(&mut alice).await, (2, 1, b"still here".to_vec()));
    let mut rest = Vec::new();
    let closed = timeout(T, bob.read_to_end(&mut rest)).await;
    assert!(closed.is_ok(), "bob 的连接应被断开");

    // 只改线路倍率：连接不断，之后按新倍率扣
    let mut cfg = anytls_config(port, &[("alice", "pw-a"), ("carol", "pw-c")]);
    cfg.revision = 3;
    cfg.inbounds[0].weight = 3.0;
    env.core.apply(&cfg).unwrap();
    alice.write_all(&frame(2, 1, b"new rate")).await.unwrap();
    assert_eq!(next_stream_frame(&mut alice).await, (2, 1, b"new rate".to_vec()));

    // 只改线路的每用户限速和高速额度：连接不断
    let mut cfg = anytls_config(port, &[("alice", "pw-a"), ("carol", "pw-c")]);
    cfg.revision = 4;
    cfg.inbounds[0].weight = 3.0;
    cfg.inbounds[0].user_speed = Some(1 << 20);
    cfg.inbounds[0].user_burst = Some(Burst { bytes: 1 << 30, rate: 375_000 });
    env.core.apply(&cfg).unwrap();
    alice.write_all(&frame(2, 1, b"new speed")).await.unwrap();
    assert_eq!(next_stream_frame(&mut alice).await, (2, 1, b"new speed".to_vec()));

    // 改密码：旧连接断开，新密码可用
    let mut cfg = anytls_config(port, &[("alice", "pw-a2"), ("carol", "pw-c")]);
    cfg.revision = 5;
    env.core.apply(&cfg).unwrap();
    assert!(timeout(T, alice.read_to_end(&mut rest)).await.is_ok());
    let mut alice = anytls_login(&env, port, "pw-a2").await;
    assert_eq!(open_stream(&mut alice, 1, &socks_addr(echo), b"1").await, "");
    assert_eq!(env.core.revision(), 5);
    // 计数在改密码后接着累计
    let a = env.core.usage().accounts.into_iter().find(|a| a.user == "alice").unwrap();
    assert!(a.up >= 12, "{a:?}");
}

#[tokio::test]
async fn kick_and_limits() {
    let env = env(false);
    let port = free_port();
    let mut cfg = anytls_config(port, &[("alice", "pw-a")]);
    cfg.users[0].limits = UserLimits { connections: Some(1), ..Default::default() };
    env.core.apply(&cfg).unwrap();
    let echo = echo_tcp().await;

    let mut c = anytls_login(&env, port, "pw-a").await;
    assert_eq!(open_stream(&mut c, 1, &socks_addr(echo), b"1").await, "");
    next_stream_frame(&mut c).await;
    assert_eq!(open_stream(&mut c, 2, &socks_addr(echo), b"1").await, "too many connections");

    assert_eq!(env.core.kick(&["alice".into(), "nobody".into()]), vec!["alice".to_string()]);
    let mut rest = Vec::new();
    assert!(timeout(T, c.read_to_end(&mut rest)).await.is_ok(), "被踢后连接应断开");
    let mut c = anytls_login(&env, port, "pw-a").await;
    assert_eq!(open_stream(&mut c, 1, &socks_addr(echo), b"1").await, "", "踢完可以重新连");
}

#[tokio::test]
async fn bad_config_keeps_previous_one() {
    let env = env(false);
    let port = free_port();
    env.core.apply(&anytls_config(port, &[("alice", "pw-a")])).unwrap();
    let mut bad = anytls_config(port, &[("alice", "pw-a")]);
    bad.revision = 9;
    bad.inbounds.clear();
    assert!(env.core.apply(&bad).is_err());
    // 端口被别人占着：同样整体放弃
    let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut clash = anytls_config(port, &[("alice", "pw-a")]);
    clash.revision = 10;
    clash.listeners.push(Listener {
        tag: "other".into(),
        port: busy.local_addr().unwrap().port(),
        bind: localhost(),
        trusted_proxies: vec![],
        forwarders: vec![],
        kind: ListenerKind::Forward(Upstream { upstream: "127.0.0.1:1".into(), proxy_protocol: false, line: None }),
    });
    assert!(env.core.apply(&clash).is_err());
    assert_eq!(env.core.revision(), 1);
    let echo = echo_tcp().await;
    let mut c = anytls_login(&env, port, "pw-a").await;
    assert_eq!(open_stream(&mut c, 1, &socks_addr(echo), b"1").await, "");
}

#[tokio::test]
async fn relay_passes_tls_through_with_client_address() {
    let env = env(false);
    let landing_port = free_port();
    let relay_port = free_port();
    // 落地：信任 127.0.0.1 发来的 PROXY 头
    let mut cfg = anytls_config(landing_port, &[("alice", "pw-a")]);
    cfg.listeners[0].trusted_proxies = vec!["127.0.0.1/32".parse().unwrap()];
    // 中转：整端口转给落地，带 PROXY 头
    cfg.listeners.push(Listener {
        tag: "line-1".into(),
        port: relay_port,
        bind: localhost(),
        trusted_proxies: vec![],
        forwarders: vec![],
        kind: ListenerKind::Forward(Upstream { upstream: format!("127.0.0.1:{landing_port}"), proxy_protocol: true, line: None }),
    });
    env.core.apply(&cfg).unwrap();
    let echo = echo_tcp().await;

    let mut c = anytls_login(&env, relay_port, "pw-a").await;
    assert_eq!(open_stream(&mut c, 1, &socks_addr(echo), b"via relay").await, "");
    assert_eq!(next_stream_frame(&mut c).await.2, b"via relay");
    let usage = env.core.usage();
    let line = usage.listeners.iter().find(|l| l.tag == "line-1").unwrap();
    assert!(line.up > 0 && line.down > 0 && line.connections == 1, "{line:?}");

    // 可信来源发来的 PROXY 头里的地址就是访问记录的来源
    let mut raw = TcpStream::connect(("127.0.0.1", landing_port)).await.unwrap();
    let header = pulse_core::proxy_protocol::encode("203.0.113.9:4444".parse().unwrap(), "127.0.0.1:1".parse().unwrap());
    raw.write_all(&header).await.unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(env.cert.clone()).unwrap();
    let ccfg = client_builder().with_root_certificates(roots).with_no_client_auth();
    let mut c = TlsConnector::from(Arc::new(ccfg)).connect(ServerName::try_from(SNI).unwrap(), raw).await.unwrap();
    let mut hello = Sha256::digest(b"pw-a").to_vec();
    hello.extend([0, 0]);
    hello.extend(frame(4, 0, b"v=2"));
    c.write_all(&hello).await.unwrap();
    assert_eq!(open_stream(&mut c, 1, &socks_addr(echo), b"x").await, "");
    let last = env.core.access_records(0, 100).records.pop().unwrap();
    assert_eq!(last.source, "203.0.113.9:4444".parse().unwrap());
}

#[tokio::test]
async fn untrusted_proxy_header_is_not_believed() {
    let env = env(false);
    let port = free_port();
    env.core.apply(&anytls_config(port, &[("alice", "pw-a")])).unwrap();
    // 127.0.0.1 不在信任列表里，PROXY 头会被当成 TLS 数据，握手失败
    let mut raw = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    raw.write_all(&pulse_core::proxy_protocol::encode("203.0.113.9:1".parse().unwrap(), "127.0.0.1:1".parse().unwrap())).await.unwrap();
    let mut b = Vec::new();
    let _ = timeout(T, raw.read_to_end(&mut b)).await.expect("应被关闭");
    assert!(env.core.access_records(0, 10).records.is_empty());
}

#[tokio::test]
async fn http_route_proxies_with_real_ip_and_websocket() {
    let env = env(false);
    let port = free_port();
    // 上游：把收到的请求头原样当响应体返回；带 Upgrade 的请求切成回显
    let up = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = up.accept().await else { return };
            tokio::spawn(async move {
                let mut req = Vec::new();
                let mut b = [0u8; 1];
                while !req.ends_with(b"\r\n\r\n") {
                    if s.read(&mut b).await.unwrap_or(0) == 0 {
                        return;
                    }
                    req.push(b[0]);
                }
                let text = String::from_utf8_lossy(&req).to_lowercase();
                if text.contains("upgrade: websocket") {
                    s.write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n").await.unwrap();
                    let (mut r, mut w) = s.split();
                    let _ = tokio::io::copy(&mut r, &mut w).await;
                } else {
                    let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}", text.len(), text);
                    let _ = s.write_all(resp.as_bytes()).await;
                }
            });
        }
    });
    let cfg = NodeConfig {
        revision: 1,
        listeners: vec![Listener {
            tag: "entry".into(),
            port,
            bind: localhost(),
            trusted_proxies: vec![],
            forwarders: vec![],
            kind: ListenerKind::Tls {
                routes: vec![Route { sni: vec!["p.test".into()], action: Action::Http { upstream: up_addr.to_string() } }],
                default: None,
            },
        }],
        certificates: certificates(),
        ..Default::default()
    };
    env.core.apply(&cfg).unwrap();

    let mut c = tls_connect(&env, port, "p.test").await;
    c.write_all(b"GET /x?y=1 HTTP/1.1\r\nHost: p.test\r\nX-Real-IP: 6.6.6.6\r\nConnection: close\r\n\r\n").await.unwrap();
    let mut resp = String::new();
    timeout(T, c.read_to_string(&mut resp)).await.unwrap().ok();
    assert!(resp.starts_with("HTTP/1.1 200"), "{resp}");
    assert!(resp.contains("get /x?y=1 http/1.1"), "{resp}");
    assert!(resp.contains("x-real-ip: 127.0.0.1"), "伪造的 X-Real-IP 必须被覆盖: {resp}");
    assert!(resp.contains("x-forwarded-proto: https"));
    assert!(resp.contains("host: p.test"));

    let mut c = tls_connect(&env, port, "p.test").await;
    c.write_all(b"GET /ws HTTP/1.1\r\nHost: p.test\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n").await.unwrap();
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        timeout(T, c.read_exact(&mut b)).await.unwrap().unwrap();
        head.push(b[0]);
    }
    assert!(head.starts_with(b"HTTP/1.1 101"), "{}", String::from_utf8_lossy(&head));
    c.write_all(b"frame-bytes").await.unwrap();
    let mut echoed = [0u8; 11];
    timeout(T, c.read_exact(&mut echoed)).await.unwrap().unwrap();
    assert_eq!(&echoed, b"frame-bytes");
}

mod shadowsocks2022 {
    use super::*;
    use shadowsocks::config::{ServerConfig, ServerType};
    use shadowsocks::context::Context;
    use shadowsocks::crypto::CipherKind;
    use shadowsocks::relay::Address;
    use shadowsocks::relay::tcprelay::proxy_stream::ProxyClientStream;
    use shadowsocks::relay::udprelay::ProxySocket;
    use shadowsocks::relay::udprelay::options::UdpSocketControlData;

    const METHOD: &str = "2022-blake3-aes-128-gcm";

    fn key(seed: u8) -> String {
        base64::engine::general_purpose::STANDARD.encode([seed; 16])
    }

    fn config(port: u16) -> NodeConfig {
        NodeConfig {
            revision: 1,
            listeners: vec![Listener {
                tag: "ss".into(),
                port,
                bind: localhost(),
                trusted_proxies: vec![],
                forwarders: vec![],
                kind: ListenerKind::Shadowsocks { inbound: "ss-in".into(), relayed: vec![] },
            }],
            inbounds: vec![Inbound {
                tag: "ss-in".into(),
                protocol: Protocol::Shadowsocks { method: METHOD.into(), key: key(1) },
                weight: 1.0,
                user_speed: None,
                user_burst: None,
            }],
            users: ["alice", "bob"]
                .iter()
                .enumerate()
                .map(|(i, n)| User {
                    name: n.to_string(),
                    limits: UserLimits::default(),
                    access: vec![Access { inbound: "ss-in".into(), secret: key(10 + i as u8) }],
                })
                .collect(),
            limits: NodeLimits::default(),
            certificates: certificates(),
        }
    }

    fn client_cfg(port: u16, user_key: &str) -> ServerConfig {
        let addr: SocketAddr = ([127, 0, 0, 1], port).into();
        ServerConfig::new(addr, format!("{}:{user_key}", key(1)), METHOD.parse::<CipherKind>().unwrap()).unwrap()
    }

    #[tokio::test]
    async fn tcp_relay_per_user() {
        let env = env(false);
        let port = free_port();
        env.core.apply(&config(port)).unwrap();
        let echo = echo_tcp().await;
        let ctx = Context::new_shared(ServerType::Local);

        let mut s = ProxyClientStream::connect(ctx.clone(), &client_cfg(port, &key(11)), Address::SocketAddress(echo)).await.unwrap();
        s.write_all(b"hello ss").await.unwrap();
        let mut b = [0u8; 8];
        timeout(T, s.read_exact(&mut b)).await.unwrap().unwrap();
        assert_eq!(&b, b"hello ss");
        let usage = env.core.usage();
        let bob = usage.accounts.iter().find(|a| a.user == "bob").unwrap();
        assert_eq!((bob.up, bob.down), (8, 8));

        // 不认识的用户 PSK：不回应
        let mut s = ProxyClientStream::connect(ctx, &client_cfg(port, &key(99)), Address::SocketAddress(echo)).await.unwrap();
        s.write_all(b"x").await.unwrap();
        assert!(timeout(Duration::from_millis(500), s.read(&mut b)).await.is_err());
    }

    /// 中转把客户端的 AnyTLS 原样转到落地的 Shadowsocks 端口：落地按 SNI 终止 TLS，
    /// 用户和流量记在中转入站名下；直连这个端口的 Shadowsocks 客户端不受影响。
    #[tokio::test]
    async fn relayed_tls_shares_the_shadowsocks_port() {
        let env = env(false);
        let (landing, relay) = (free_port(), free_port());
        let mut cfg = config(landing);
        cfg.listeners[0].trusted_proxies = vec!["127.0.0.1/32".parse().unwrap()];
        cfg.listeners[0].kind = ListenerKind::Shadowsocks {
            inbound: "ss-in".into(),
            relayed: vec![Route { sni: vec![SNI.into()], action: Action::Anytls { inbound: "via-relay".into() } }],
        };
        cfg.listeners.push(Listener {
            tag: "relay".into(),
            port: relay,
            bind: localhost(),
            trusted_proxies: vec![],
            forwarders: vec![],
            kind: ListenerKind::Forward(Upstream { upstream: format!("127.0.0.1:{landing}"), proxy_protocol: true, line: None }),
        });
        cfg.inbounds.push(Inbound { tag: "via-relay".into(), protocol: Protocol::Anytls { padding: None }, weight: 2.0, user_speed: None, user_burst: None });
        cfg.users.push(User {
            name: "carol".into(),
            limits: UserLimits::default(),
            access: vec![Access { inbound: "via-relay".into(), secret: "pw-c".into() }],
        });
        env.core.apply(&cfg).unwrap();
        let echo = echo_tcp().await;

        let mut c = anytls_login(&env, relay, "pw-c").await;
        assert_eq!(open_stream(&mut c, 1, &socks_addr(echo), b"relayed").await, "");
        assert_eq!(next_stream_frame(&mut c).await.2, b"relayed");
        let usage = env.core.usage();
        let carol = usage.accounts.iter().find(|a| a.user == "carol").unwrap();
        assert_eq!((carol.inbound.as_str(), carol.up, carol.down), ("via-relay", 7, 7));

        // 同一端口直连的 Shadowsocks 照常可用（可信来源没带 PROXY 头时按普通连接处理）
        let ctx = Context::new_shared(ServerType::Local);
        let mut s = ProxyClientStream::connect(ctx, &client_cfg(landing, &key(10)), Address::SocketAddress(echo)).await.unwrap();
        s.write_all(b"direct").await.unwrap();
        let mut b = [0u8; 6];
        timeout(T, s.read_exact(&mut b)).await.unwrap().unwrap();
        assert_eq!(&b, b"direct");
    }

    /// PROXY v2 头（IPv4）。`udp` 为真时传输类型记成 DGRAM。
    fn proxy_v2(source: SocketAddr, dest: SocketAddr, udp: bool) -> Vec<u8> {
        let (SocketAddr::V4(s), SocketAddr::V4(d)) = (source, dest) else { panic!("只写了 IPv4") };
        let mut h = b"\r\n\r\n\0\r\nQUIT\n".to_vec();
        h.extend([0x21, if udp { 0x12 } else { 0x11 }, 0, 12]);
        h.extend(s.ip().octets());
        h.extend(d.ip().octets());
        h.extend(s.port().to_be_bytes());
        h.extend(d.port().to_be_bytes());
        h
    }

    /// 外部端口转发（如 zf）在 SS 前面：出口带 PROXY 头说明用户真实地址，头后面仍是 SS。
    /// 这个端口同时接收自家中转转来的 TLS，带头的 SS 也不能被当成中转。
    #[tokio::test]
    async fn forwarder_proxy_header_gives_the_real_source() {
        use tunnel_proto::addr::Target;
        use tunnel_proto::ss;

        let env = env(false);
        let port = free_port();
        let mut cfg = config(port);
        // 和线上一样监听所有地址：双栈套接字上 IPv4 对端是 ::ffff: 形式，也要认得出转发出口
        cfg.listeners[0].bind = None;
        cfg.listeners[0].trusted_proxies = vec!["127.0.0.2/32".parse().unwrap()];
        cfg.listeners[0].forwarders = vec!["127.0.0.1/32".parse().unwrap()];
        cfg.listeners[0].kind = ListenerKind::Shadowsocks {
            inbound: "ss-in".into(),
            relayed: vec![Route { sni: vec![SNI.into()], action: Action::Anytls { inbound: "at".into() } }],
        };
        cfg.inbounds.push(Inbound { tag: "at".into(), protocol: Protocol::Anytls { padding: None }, weight: 1.0, user_speed: None, user_burst: None });
        env.core.apply(&cfg).unwrap();
        let landing: SocketAddr = ([127, 0, 0, 1], port).into();
        let user = |name: &str| env.core.usage().accounts.into_iter().find(|a| a.user == name).unwrap();

        // TCP：带头的 SS 连接照常转发，来源记成头里的地址
        let echo = echo_tcp().await;
        let real_tcp: SocketAddr = "203.0.113.9:5555".parse().unwrap();
        let mut tcp = TcpStream::connect(landing).await.unwrap();
        tcp.write_all(&proxy_v2(real_tcp, landing, false)).await.unwrap();
        let ctx = Context::new_shared(ServerType::Local);
        let mut s = ProxyClientStream::from_stream(ctx, tcp, &client_cfg(port, &key(11)), Address::SocketAddress(echo));
        s.write_all(b"via zf").await.unwrap();
        let mut b = [0u8; 6];
        timeout(T, s.read_exact(&mut b)).await.unwrap().unwrap();
        assert_eq!(&b, b"via zf");
        assert_eq!(user("bob").sources, vec![real_tcp.ip()]);

        // UDP：每个包开头可以带头；同一条流后面不带头的包沿用之前报的地址
        let echo = echo_udp().await;
        let real_udp: SocketAddr = "203.0.113.10:6666".parse().unwrap();
        let client = ss::Client::new(ss::method(METHOD).unwrap(), &format!("{}:{}", key(1), key(10))).unwrap();
        let mut session = client.udp();
        let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        for (i, with_header) in [true, false].into_iter().enumerate() {
            let mut pkt = bytes::BytesMut::new();
            session.encode(&Target::from(echo), format!("dgram-{i}").as_bytes(), &mut pkt);
            let mut wire = if with_header { proxy_v2(real_udp, landing, true) } else { vec![] };
            wire.extend(&pkt);
            sock.send_to(&wire, landing).await.unwrap();
            let mut buf = vec![0u8; 65536];
            let (n, _) = timeout(T, sock.recv_from(&mut buf)).await.expect("等回包超时").unwrap();
            let (from, len) = session.decode(&mut buf[..n]).unwrap();
            assert_eq!((from, &buf[..len]), (Target::from(echo), format!("dgram-{i}").as_bytes()));
        }
        assert_eq!(user("alice").sources, vec![real_udp.ip()]);

        let log = env.core.access_records(0, 10).records;
        let sources: Vec<SocketAddr> = log.iter().map(|r| r.source).collect();
        assert_eq!(sources, [real_tcp, real_udp], "{log:?}");
    }

    #[tokio::test]
    async fn relayed_routes_require_trusted_proxies() {
        let env = env(false);
        let mut cfg = config(free_port());
        cfg.listeners[0].kind = ListenerKind::Shadowsocks {
            inbound: "ss-in".into(),
            relayed: vec![Route { sni: vec![SNI.into()], action: Action::Anytls { inbound: "x".into() } }],
        };
        cfg.inbounds.push(Inbound { tag: "x".into(), protocol: Protocol::Anytls { padding: None }, weight: 1.0, user_speed: None, user_burst: None });
        assert!(env.core.apply(&cfg).is_err());
    }

    #[tokio::test]
    async fn udp_relay_per_user() {
        let env = env(false);
        let port = free_port();
        env.core.apply(&config(port)).unwrap();
        let echo = echo_udp().await;
        let ctx = Context::new_shared(ServerType::Local);
        let sock = ProxySocket::connect(ctx, &client_cfg(port, &key(10))).await.unwrap();
        let mut ctrl = UdpSocketControlData::default();
        ctrl.client_session_id = rand::random();
        for i in 0..3u64 {
            ctrl.packet_id = i + 1;
            sock.send_with_ctrl(&Address::SocketAddress(echo), &ctrl, format!("dgram-{i}").as_bytes()).await.unwrap();
            let mut buf = vec![0u8; 65536];
            let (n, from, _, _) = timeout(T, sock.recv_with_ctrl(&mut buf)).await.expect("等回包超时").unwrap();
            assert_eq!(&buf[..n], format!("dgram-{i}").as_bytes());
            assert_eq!(from, Address::SocketAddress(echo));
        }
        let alice = env.core.usage().accounts.into_iter().find(|a| a.user == "alice").unwrap();
        assert_eq!((alice.up, alice.down, alice.connections), (21, 21, 1));
        // 重放同一个包序号：不应再收到回包
        sock.send_with_ctrl(&Address::SocketAddress(echo), &ctrl, b"replay").await.unwrap();
        let mut buf = vec![0u8; 65536];
        assert!(timeout(Duration::from_millis(500), sock.recv_with_ctrl(&mut buf)).await.is_err());
    }
}

#[tokio::test]
async fn certificate_swap_keeps_existing_connections() {
    let env = env(false);
    let port = free_port();
    let echo = echo_tcp().await;
    let mut cfg = anytls_config(port, &[("alice", "pw-a")]);
    env.core.apply(&cfg).unwrap();
    assert_eq!(env.core.certificates().len(), 1);

    let mut old = anytls_login(&env, port, "pw-a").await;
    assert_eq!(open_stream(&mut old, 1, &socks_addr(echo), b"before").await, "");
    assert_eq!(next_stream_frame(&mut old).await, (2, 1, b"before".to_vec()));

    // 换成另一张证书
    let fresh = rcgen::generate_simple_self_signed(vec![SNI.to_string()]).unwrap();
    cfg.revision = 2;
    cfg.certificates = vec![Certificate { names: vec![SNI.into()], chain: fresh.cert.pem(), key: fresh.signing_key.serialize_pem() }];
    let report = env.core.apply(&cfg).unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(env.core.certificates()[0].sha256.len(), 64);

    // 已有连接照常转发
    old.write_all(&frame(2, 1, b"after")).await.unwrap();
    assert_eq!(next_stream_frame(&mut old).await, (2, 1, b"after".to_vec()));

    // 新连接拿到的是新证书：只信任旧证书的客户端握手失败，信任新证书的成功
    let handshake = |trust: CertificateDer<'static>| async move {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(trust).unwrap();
        let cfg = client_builder().with_root_certificates(roots).with_no_client_auth();
        let tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        TlsConnector::from(Arc::new(cfg)).connect(ServerName::try_from(SNI).unwrap(), tcp).await
    };
    assert!(handshake(env.cert.clone()).await.is_err());
    assert!(handshake(fresh.cert.der().clone()).await.is_ok());

    // 路由的域名没有证书时给出警告，配置照样生效
    cfg.revision = 3;
    cfg.certificates.clear();
    let report = env.core.apply(&cfg).unwrap();
    assert!(report.warnings.iter().any(|w| w.contains("no certificate for a.test")), "{:?}", report.warnings);
    assert_eq!(env.core.revision(), 3);
    let listeners = env.core.listeners();
    assert_eq!((listeners.len(), listeners[0].tag.as_str(), listeners[0].port), (1, "entry", port));
    // 换证书前建立的那条连接还在；刚才握手成功的那条服务端还在等认证，也算
    assert_eq!(listeners[0].connections, 2);
}

fn tsubasa_config(revision: u64, port: u16, key: &str, users: &[&str]) -> NodeConfig {
    NodeConfig {
        revision,
        listeners: vec![Listener {
            tag: "ts".into(),
            port,
            bind: localhost(),
            trusted_proxies: vec![],
            forwarders: vec![],
            kind: ListenerKind::Tsubasa { inbound: "ts".into() },
        }],
        inbounds: vec![Inbound {
            tag: "ts".into(),
            protocol: Protocol::Tsubasa { key: key.into(), fec: true, harq: true, obfs: false, pq: false, site: None },
            weight: 1.0,
            user_speed: None,
            user_burst: None,
        }],
        users: users
            .iter()
            .map(|name| User {
                name: name.to_string(),
                limits: UserLimits::default(),
                access: vec![Access { inbound: "ts".into(), secret: format!("pw-{name}") }],
            })
            .collect(),
        limits: NodeLimits::default(),
        certificates: vec![],
    }
}

async fn tsubasa_connect(port: u16, key: &str) -> std::io::Result<tunnel_proto::tsubasa::stream::TsubasaMux> {
    let mut cfg = tunnel_proto::tsubasa::session::TsubasaConfig::from_password(key);
    cfg.pq = false;
    cfg.calibrate = false;
    let client = tunnel_proto::tsubasa::session::TsubasaClient::connect(SocketAddr::from(([127, 0, 0, 1], port)), cfg).await?;
    Ok(tunnel_proto::tsubasa::stream::TsubasaMux::from_client(Arc::new(client)))
}

/// 经 TsubasaMux 开一条流连回显服务，写并读回同等长度的数据；超时或失败为 None。
async fn tsubasa_echo(mux: &tunnel_proto::tsubasa::stream::TsubasaMux, echo: SocketAddr, msg: &[u8], wait: Duration) -> Option<Vec<u8>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let target = tunnel_proto::addr::Target::from(echo);
    let mut s = timeout(wait, mux.open_stream(&target)).await.ok()?.ok()?;
    timeout(wait, s.write_all(msg)).await.ok()?.ok()?;
    let mut buf = vec![0u8; msg.len()];
    timeout(wait, s.read_exact(&mut buf)).await.ok()?.ok()?;
    Some(buf)
}

#[tokio::test]
async fn tsubasa_key_change_replaces_listener() {
    let env = env(false);
    let port = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let echo = echo_tcp().await;

    env.core.apply(&tsubasa_config(1, port, "key-one", &["alice"])).unwrap();
    let first = tsubasa_connect(port, "key-one").await.unwrap();
    assert_eq!(tsubasa_echo(&first, echo, b"hi", T).await.as_deref(), Some(&b"hi"[..]));

    // 只改用户：监听不换，已有会话不断，且新加用户 bob 可用独立密码接入
    env.core.apply(&tsubasa_config(2, port, "key-one", &["alice", "bob"])).unwrap();
    assert_eq!(tsubasa_echo(&first, echo, b"same key", T).await.as_deref(), Some(&b"same key"[..]));
    let bob = tsubasa_connect(port, "pw-bob").await.unwrap();
    assert_eq!(tsubasa_echo(&bob, echo, b"bob-msg", T).await.as_deref(), Some(&b"bob-msg"[..]));

    // 换密钥：旧会话立即作废，旧密钥握不上手，新密钥可用
    env.core.apply(&tsubasa_config(3, port, "key-two", &["alice", "bob"])).unwrap();
    assert_eq!(tsubasa_echo(&first, echo, b"stale", Duration::from_secs(1)).await, None, "old session must die with the old key");
    let stale = timeout(Duration::from_millis(1500), tsubasa_connect(port, "key-one")).await;
    assert!(!matches!(stale, Ok(Ok(_))), "old key must not handshake any more");
    let second = tsubasa_connect(port, "key-two").await.unwrap();
    assert_eq!(tsubasa_echo(&second, echo, b"new key", T).await.as_deref(), Some(&b"new key"[..]));

    // 删掉入站：端口放开，能被别人绑定
    let mut cfg = tsubasa_config(4, port, "key-two", &[]);
    cfg.listeners.clear();
    cfg.inbounds.clear();
    env.core.apply(&cfg).unwrap();
    let mut freed = false;
    for _ in 0..50 {
        if std::net::UdpSocket::bind(("127.0.0.1", port)).is_ok() {
            freed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(freed, "udp port {port} still held after the inbound was removed");
}

/// 装成浏览器的客户端用自己的密码也能进，流量记在自己名下；同一端口上不伪装的照样能用。
#[tokio::test]
async fn tsubasa_quic_look_is_billed_to_the_user() {
    let env = env(false);
    let port = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut node = tsubasa_config(1, port, "shared", &["alice", "bob"]);
    let Protocol::Tsubasa { site, .. } = &mut node.inbounds[0].protocol else { unreachable!() };
    *site = Some("127.0.0.1:9".into());
    env.core.apply(&node).unwrap();
    let echo = echo_tcp().await;
    let mut cfg = tunnel_proto::tsubasa::session::TsubasaConfig::from_password("pw-bob");
    cfg.look = Some("www.example.com".into());
    let client = tunnel_proto::tsubasa::session::TsubasaClient::connect(SocketAddr::from(([127, 0, 0, 1], port)), cfg).await.unwrap();
    let bob = tunnel_proto::tsubasa::stream::TsubasaMux::from_client(Arc::new(client));
    assert_eq!(tsubasa_echo(&bob, echo, &[7; 5000], T).await, Some(vec![7; 5000]));
    let alice = tsubasa_connect(port, "pw-alice").await.unwrap();
    assert_eq!(tsubasa_echo(&alice, echo, b"plain", T).await.as_deref(), Some(&b"plain"[..]));
    let used = |name: &str| env.core.usage().accounts.into_iter().find(|a| a.user == name).map(|a| (a.up, a.down));
    assert_eq!((used("bob"), used("alice")), (Some((5000, 5000)), Some((5, 5))));
}

#[tokio::test]
async fn tsubasa_udp_is_relayed_and_billed_to_the_user() {
    let env = env(false);
    let port = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    env.core.apply(&tsubasa_config(1, port, "shared", &["alice"])).unwrap();
    let echo = echo_udp().await;
    let mux = tsubasa_connect(port, "pw-alice").await.unwrap();
    let flow = mux.open_udp(&tunnel_proto::addr::Target::from(echo)).await.unwrap();
    for msg in [vec![1u8; 7], vec![2; 1200], vec![3; 4000]] {
        flow.send(&msg).unwrap();
        assert_eq!(timeout(T, flow.recv()).await.expect("等回包超时").unwrap(), msg);
    }
    let alice = env.core.usage().accounts.into_iter().find(|a| a.user == "alice").unwrap();
    assert_eq!((alice.up, alice.down, alice.connections), (5207, 5207, 1));
    // 客户端放掉，节点随即回收
    drop(flow);
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if env.core.usage().accounts.iter().find(|a| a.user == "alice").unwrap().connections == 0 {
            return;
        }
    }
    panic!("UDP 会话没有回收");
}

/// UDP 流结束时，回包可能正写到一半：客户端暂时没在收。同一条连接上的其他流不能因此断掉。
#[tokio::test]
async fn ending_a_udp_stream_mid_write_keeps_the_connection() {
    let env = env(false);
    let port = free_port();
    env.core.apply(&anytls_config(port, &[("alice", "pw")])).unwrap();
    let (udp, tcp) = (echo_udp().await, echo_tcp().await);
    let c = anytls_login(&env, port, "pw").await;
    let (mut r, mut w) = tokio::io::split(c);

    let magic = b"sp.v2.udp-over-tcp.arpa";
    let mut open = vec![3, magic.len() as u8];
    open.extend(magic);
    open.extend([0, 0, 1]);
    open.extend(socks_addr(udp));
    w.write_all(&frame(1, 1, b"")).await.unwrap();
    w.write_all(&frame(2, 1, &open)).await.unwrap();
    // 只发不收，直到回包把连接的缓冲塞满
    let mut pkt = 8000u16.to_be_bytes().to_vec();
    pkt.resize(8002, 7);
    for _ in 0..2500 {
        w.write_all(&frame(2, 1, &pkt)).await.unwrap();
    }
    w.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    w.write_all(&frame(3, 1, b"")).await.unwrap();
    w.write_all(&frame(1, 3, b"")).await.unwrap();
    let mut data = socks_addr(tcp);
    data.extend(b"still here");
    w.write_all(&frame(2, 3, &data)).await.unwrap();
    w.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;

    let mut got = Vec::new();
    while got.len() < 10 {
        let (cmd, sid, d) = next_stream_frame(&mut r).await;
        if (cmd, sid) == (2, 3) {
            got.extend(d);
        }
    }
    assert_eq!(got, b"still here");
}

/// 用户被踢后，Nyx 上正在进行的下载要停，不能一直传到完。
#[tokio::test]
async fn kicking_a_user_stops_nyx_downloads() {
    use tunnel_proto::addr::{SOCKS, Target};
    use tunnel_proto::nyx::{HandshakeConfig, PaddingPolicy, session::NyxSession};

    let env = env(false);
    let port = free_port();
    let mut cfg = anytls_config(port, &[("alice", "pw")]);
    cfg.inbounds[0].protocol = Protocol::Nyx { header_name: None };
    cfg.listeners[0].kind = ListenerKind::Tls { routes: vec![Route { sni: vec![SNI.into()], action: Action::Nyx { inbound: "at".into() } }], default: None };
    env.core.apply(&cfg).unwrap();
    let source = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let to = Target::from(source.local_addr().unwrap());
    let (stopped, wait) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let (mut c, _) = source.accept().await.unwrap();
        while c.write_all(&[7; 1024]).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let _ = stopped.send(());
    });
    let tls = tls_connect(&env, port, SNI).await;
    let mut ex = [0u8; 32];
    tls.get_ref().1.export_keying_material(&mut ex, b"EXPORTER-nyx-channel-binding", None).unwrap();
    let hs = HandshakeConfig { host: SNI, path: "/api/v1/events", header_name: "X-Request-Id" };
    let (mut r, mut w) = NyxSession::connect(tls, b"pw", &ex, &hs, PaddingPolicy::default()).await.unwrap().into_split();
    let mut b = bytes::BytesMut::new();
    tunnel_proto::addr::write(&mut b, &to, SOCKS);
    w.send_data(1, &b).await.unwrap();
    w.flush().await.unwrap();
    assert!(!timeout(T, r.recv()).await.unwrap().unwrap().payload.is_empty());
    tokio::spawn(async move { while r.recv().await.is_ok() {} });
    env.core.kick(&["alice".into()]);
    timeout(T, wait).await.expect("被踢后下载还在继续").unwrap();
}

#[tokio::test]
async fn nyx_carries_udp_next_to_tcp() {
    use tunnel_proto::addr::{SOCKS, Target};
    use tunnel_proto::nyx::{FLAG_FIN, HandshakeConfig, PaddingPolicy, session::NyxSession};
    use tunnel_proto::uot;

    let env = env(false);
    let port = free_port();
    let mut cfg = anytls_config(port, &[("alice", "pw")]);
    cfg.inbounds[0].protocol = Protocol::Nyx { header_name: None };
    cfg.listeners[0].kind = ListenerKind::Tls { routes: vec![Route { sni: vec![SNI.into()], action: Action::Nyx { inbound: "at".into() } }], default: None };
    env.core.apply(&cfg).unwrap();
    let (udp, tcp) = (echo_udp().await, echo_tcp().await);

    let tls = tls_connect(&env, port, SNI).await;
    let mut ex = [0u8; 32];
    tls.get_ref().1.export_keying_material(&mut ex, b"EXPORTER-nyx-channel-binding", None).unwrap();
    let hs = HandshakeConfig { host: SNI, path: "/api/v1/events", header_name: "X-Request-Id" };
    let (mut r, mut w) = NyxSession::connect(tls, b"pw", &ex, &hs, PaddingPolicy::default()).await.unwrap().into_split();

    // 流 1 固定目标，流 2 每个包带目标，流 3 是 TCP
    let magic = Target::domain("sp.v2.udp-over-tcp.arpa", 0).unwrap();
    let to = Target::from(udp);
    for (id, connect) in [(1u32, 1u8), (2, 0)] {
        let mut b = bytes::BytesMut::new();
        tunnel_proto::addr::write(&mut b, &magic, SOCKS);
        b.extend_from_slice(&[connect]);
        tunnel_proto::addr::write(&mut b, &to, SOCKS);
        for len in [5usize, 1200] {
            uot::put_packet_header(&mut b, (connect == 0).then_some(&to), len as u16);
            b.extend_from_slice(&vec![id as u8; len]);
        }
        w.send_data(id, &b).await.unwrap();
    }
    let mut b = bytes::BytesMut::new();
    tunnel_proto::addr::write(&mut b, &Target::from(tcp), SOCKS);
    b.extend_from_slice(b"hello");
    w.send_data(3, &b).await.unwrap();
    w.flush().await.unwrap();

    let head = 1 + 4 + 2;
    let want = [0, 2 * 2 + 1205, 2 * (2 + head) + 1205, 5];
    let mut got: [Vec<u8>; 4] = Default::default();
    while (1..4).any(|i| got[i].len() < want[i]) {
        let f = timeout(T, r.recv()).await.expect("等回包超时").unwrap();
        got[f.stream_id as usize].extend_from_slice(f.payload);
    }
    for (id, fixed) in [(1usize, Some(&to)), (2, None)] {
        let mut s = &got[id][..];
        let mut lens = Vec::new();
        for _ in 0..2 {
            let mut p = Vec::new();
            let from = uot::read_packet(&mut s, fixed, &mut p).await.unwrap();
            assert_eq!(from.as_ref(), fixed.is_none().then_some(&to));
            assert!(p.iter().all(|&x| x == id as u8));
            lens.push(p.len());
        }
        lens.sort_unstable();
        assert_eq!(lens, [5, 1200]);
    }
    assert_eq!(got[3], b"hello");
    let alice = env.core.usage().accounts.into_iter().find(|a| a.user == "alice").unwrap();
    assert_eq!((alice.up, alice.down), (2 * 1205 + 5, 2 * 1205 + 5));

    // 关掉一条 UDP 流，节点回一个结束帧，另一条照常
    w.send_fin(1).await.unwrap();
    let mut one = Vec::new();
    uot::put_packet_header(&mut one, Some(&to), 3);
    one.extend_from_slice(b"end");
    w.send_data(2, &one).await.unwrap();
    w.flush().await.unwrap();
    let (mut fin, mut echoed) = (false, false);
    while !(fin && echoed) {
        let f = timeout(T, r.recv()).await.expect("等结束帧超时").unwrap();
        fin |= f.stream_id == 1 && f.flags == FLAG_FIN;
        echoed |= f.stream_id == 2 && f.payload.ends_with(b"end");
    }
}

/// 下载到一半关掉一条 TCP 流（比如关网页），同一条连接上的其他流不能断。
#[tokio::test]
async fn closing_a_download_mid_write_keeps_the_connection() {
    let env = env(false);
    let port = free_port();
    env.core.apply(&anytls_config(port, &[("alice", "pw")])).unwrap();
    let tcp = echo_tcp().await;
    let flood = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let flood_addr = flood.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut c, _) = flood.accept().await.unwrap();
        while c.write_all(&[7; 65536]).await.is_ok() {}
    });
    let c = anytls_login(&env, port, "pw").await;
    let (mut r, mut w) = tokio::io::split(c);
    w.write_all(&frame(1, 1, b"")).await.unwrap();
    w.write_all(&frame(2, 1, &socks_addr(flood_addr))).await.unwrap();
    w.flush().await.unwrap();
    // 不收，直到下载把连接的缓冲塞满
    tokio::time::sleep(Duration::from_millis(700)).await;
    w.write_all(&frame(3, 1, b"")).await.unwrap();
    w.write_all(&frame(1, 3, b"")).await.unwrap();
    let mut data = socks_addr(tcp);
    data.extend(b"still here");
    w.write_all(&frame(2, 3, &data)).await.unwrap();
    w.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut got = Vec::new();
    while got.len() < 10 {
        let (cmd, sid, d) = next_stream_frame(&mut r).await;
        if (cmd, sid) == (2, 3) {
            got.extend(d);
        }
    }
    assert_eq!(got, b"still here");
}

type NyxHalves = (
    tunnel_proto::nyx::session::NyxReader<tokio::io::ReadHalf<tokio_rustls::client::TlsStream<TcpStream>>>,
    tunnel_proto::nyx::session::NyxWriter<tokio::io::WriteHalf<tokio_rustls::client::TlsStream<TcpStream>>>,
);

async fn nyx_login(env: &Env) -> NyxHalves {
    use tunnel_proto::nyx::{HandshakeConfig, PaddingPolicy, session::NyxSession};
    let port = free_port();
    let mut cfg = anytls_config(port, &[("alice", "pw")]);
    cfg.inbounds[0].protocol = Protocol::Nyx { header_name: None };
    cfg.listeners[0].kind = ListenerKind::Tls { routes: vec![Route { sni: vec![SNI.into()], action: Action::Nyx { inbound: "at".into() } }], default: None };
    env.core.apply(&cfg).unwrap();
    let tls = tls_connect(env, port, SNI).await;
    let mut ex = [0u8; 32];
    tls.get_ref().1.export_keying_material(&mut ex, b"EXPORTER-nyx-channel-binding", None).unwrap();
    let hs = HandshakeConfig { host: SNI, path: "/api/v1/events", header_name: "X-Request-Id" };
    NyxSession::connect(tls, b"pw", &ex, &hs, PaddingPolicy::default()).await.unwrap().into_split()
}

/// 一条流的目标不再收数据，只断开这一条，同一连接上的其他流照常。
#[tokio::test]
async fn nyx_stuck_upload_does_not_block_other_streams() {
    use tunnel_proto::nyx::FLAG_FIN;
    let env = env(false);
    let echo = echo_tcp().await;
    let stuck = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stuck_addr = stuck.local_addr().unwrap();
    tokio::spawn(async move {
        let _held = stuck.accept().await.unwrap();
        std::future::pending::<()>().await
    });
    let (mut r, mut w) = nyx_login(&env).await;
    w.send_data(3, &[&socks_addr(echo)[..], b"hi"].concat()).await.unwrap();
    w.send_data(1, &socks_addr(stuck_addr)).await.unwrap();
    w.flush().await.unwrap();
    assert_eq!(timeout(T, r.recv()).await.unwrap().unwrap().payload, b"hi");
    tokio::spawn(async move {
        let big = vec![1u8; 16384];
        for _ in 0..1280 {
            w.send_data(1, &big).await.unwrap();
        }
        w.send_data(3, b"yo").await.unwrap();
        w.flush().await.unwrap();
        std::future::pending::<()>().await
    });
    let (mut reset, mut echoed) = (false, false);
    timeout(Duration::from_secs(15), async {
        while !(reset && echoed) {
            let f = r.recv().await.unwrap();
            reset |= f.stream_id == 1 && f.flags == FLAG_FIN;
            echoed |= f.stream_id == 3 && f.payload == b"yo";
        }
    })
    .await
    .expect("一条流堵住，其他流也不通了");
}

/// 流结束后还在路上的数据不能被当成新流，否则节点会去连数据里碰巧像地址的地方。
#[tokio::test]
async fn nyx_late_data_does_not_open_a_connection() {
    let env = env(false);
    let gone = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gone_addr = gone.local_addr().unwrap();
    tokio::spawn(async move { drop(gone.accept().await.unwrap()) });
    let other = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let late = socks_addr(other.local_addr().unwrap());
    let (_r, mut w) = nyx_login(&env).await;
    w.send_data(1, &socks_addr(gone_addr)).await.unwrap();
    w.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    for _ in 0..6 {
        w.send_data(1, &late).await.unwrap();
        w.flush().await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(timeout(Duration::from_secs(1), other.accept()).await.is_err(), "迟到的数据被当成了新流");
}
