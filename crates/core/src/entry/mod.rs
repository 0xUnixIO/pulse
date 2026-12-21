//! 入口层：监听端口、接收中转传来的真实地址、按 SNI 分流、终止 TLS 或原样转发。

pub(crate) mod http;
pub(crate) mod prefixed;
pub mod tls;

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::Duration;

use arc_swap::ArcSwap;
use bytes::BytesMut;
use ipnet::IpNet;
use parking_lot::Mutex;
use socket2::{Domain, SockRef, Socket, TcpKeepalive, Type};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::time::{Instant, sleep, timeout, timeout_at};
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;

use self::http::Upstreams;
use self::prefixed::Prefixed;
use crate::inbound::anytls::{self, Auth};
use crate::inbound::{nyx, shadowsocks, ss_udp};
use crate::nic::{self, MeteredTcp, Owner};
use crate::outbound::{canonical, canonical_addr};
use crate::proxy_protocol::{self, Parsed};
use crate::relay::{LineCounters, Meter, relay};
use crate::sni::{self, Peek};
use crate::state::Shared;

pub(crate) struct EntryCtx {
    pub shared: Arc<Shared>,
    pub tls: TlsAcceptor,
    pub http: Arc<Upstreams>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Upstream {
    pub addr: Arc<str>,
    pub proxy_protocol: bool,
    /// 服务的中转入站标签，网卡字节按它记。
    pub line: Option<Arc<str>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Anytls(Arc<str>),
    Nyx(Arc<str>),
    Passthrough(Upstream),
    Http(Arc<str>),
}

#[derive(Default)]
pub(crate) struct Routes {
    pub exact: HashMap<String, Action>,
    /// `*.example.com` 存成 `example.com`。
    pub wildcard: HashMap<String, Action>,
    pub default: Option<Action>,
}

impl Routes {
    fn find(&self, sni: Option<&str>) -> Option<&Action> {
        if let Some(name) = sni {
            if let Some(a) = self.exact.get(name) {
                return Some(a);
            }
            if let Some((_, parent)) = name.split_once('.')
                && let Some(a) = self.wildcard.get(parent)
            {
                return Some(a);
            }
        }
        self.default.as_ref()
    }
}

pub(crate) enum Kind {
    Tls(Routes),
    /// `relayed`：可信中转带 PROXY 头转来的 TLS 走这组路由，其余按 Shadowsocks 处理。
    Shadowsocks {
        inbound: Arc<str>,
        relayed: Option<Routes>,
    },
    Tsubasa {
        inbound: Arc<str>,
    },
    Forward(Upstream),
}

pub(crate) struct PortSpec {
    /// 自家中转：可以带 PROXY 头；Shadowsocks 端口上带头的连接是转来的 TLS。
    pub trusted: Vec<IpNet>,
    /// 外部端口转发的出口：可以带 PROXY 头（TCP 和 UDP），头后面仍是本端口自己的协议。
    pub forwarders: Vec<IpNet>,
    pub kind: Kind,
    /// 这一代配置下建立的连接。端口改成别的用途时取消，旧连接随之断开。
    pub generation: CancellationToken,
    pub line: Arc<LineCounters>,
}

impl PortSpec {
    /// 对端是不是自家中转。双栈套接字上的 IPv4 对端是 ::ffff: 形式，先还原再比。
    pub fn is_relay(&self, ip: IpAddr) -> bool {
        let ip = canonical(ip);
        self.trusted.iter().any(|n| n.contains(&ip))
    }

    /// 对端是不是外部端口转发的出口。地址形式同上。
    pub fn is_forwarder(&self, ip: IpAddr) -> bool {
        let ip = canonical(ip);
        self.forwarders.iter().any(|n| n.contains(&ip))
    }
}

pub(crate) struct Port {
    pub spec: ArcSwap<PortSpec>,
    pub stop: CancellationToken,
    pub udp: Mutex<Option<CancellationToken>>,
    pub tsubasa: Mutex<Option<crate::inbound::tsubasa::TsubasaRun>>,
}

/// 未指定地址时监听双栈 `[::]`，机器没有 IPv6 时退回 `0.0.0.0`。
fn bind_addrs(bind: Option<IpAddr>, port: u16) -> Vec<SocketAddr> {
    match bind {
        Some(ip) => vec![SocketAddr::new(ip, port)],
        None => vec![(Ipv6Addr::UNSPECIFIED, port).into(), (Ipv4Addr::UNSPECIFIED, port).into()],
    }
}

fn socket_for(addr: SocketAddr, ty: Type) -> io::Result<Socket> {
    let s = Socket::new(Domain::for_address(addr), ty, None)?;
    if addr.is_ipv6() && addr.ip().is_unspecified() {
        s.set_only_v6(false)?;
    }
    s.set_reuse_address(true)?;
    s.set_nonblocking(true)?;
    Ok(s)
}

pub(crate) fn bind_tcp(bind: Option<IpAddr>, port: u16) -> io::Result<std::net::TcpListener> {
    let mut last = None;
    for addr in bind_addrs(bind, port) {
        let r = socket_for(addr, Type::STREAM).and_then(|s| {
            s.bind(&addr.into())?;
            s.listen(4096)?;
            Ok(s)
        });
        match r {
            Ok(s) => return Ok(s.into()),
            // 端口被占用时换地址族也没用，直接报错。
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => return Err(e),
            Err(e) => last = Some(e),
        }
    }
    Err(last.expect("至少尝试了一个地址"))
}

pub(crate) fn bind_udp(bind: Option<IpAddr>, port: u16) -> io::Result<std::net::UdpSocket> {
    let mut last = None;
    for addr in bind_addrs(bind, port) {
        let r = socket_for(addr, Type::DGRAM).and_then(|s| {
            // 突发的包先放在内核里，比在用户态丢掉好。
            let _ = s.set_recv_buffer_size(4 << 20);
            let _ = s.set_send_buffer_size(4 << 20);
            s.bind(&addr.into())?;
            Ok(s)
        });
        match r {
            Ok(s) => return Ok(s.into()),
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => return Err(e),
            Err(e) => last = Some(e),
        }
    }
    Err(last.expect("至少尝试了一个地址"))
}

/// 接受连接，直到端口被撤掉。
pub(crate) async fn accept_loop(listener: TcpListener, port: Arc<Port>, ctx: Arc<EntryCtx>) {
    loop {
        let (tcp, peer) = tokio::select! {
            _ = port.stop.cancelled() => return,
            r = listener.accept() => match r {
                Ok(x) => x,
                Err(e) => {
                    // 文件描述符用完之类：稍等再试，不要空转。
                    tracing::warn!("accept 失败: {e}");
                    sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
        };
        let Ok(permit) = ctx.shared.connections.clone().try_acquire_owned() else {
            continue;
        };
        let spec = port.spec.load_full();
        let ctx = ctx.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let _live = Live::new(&spec.line.connections);
            let generation = spec.generation.clone();
            tokio::select! {
                _ = handle(tcp, canonical_addr(peer), &spec, &ctx) => {}
                _ = generation.cancelled() => {}
            }
        });
    }
}

/// 运行 Shadowsocks 端口的 UDP 部分。
pub(crate) fn start_udp(sock: std::net::UdpSocket, port: &Arc<Port>, shared: &Arc<Shared>) -> io::Result<()> {
    let sock = Arc::new(UdpSocket::from_std(sock)?);
    let stop = port.stop.child_token();
    *port.udp.lock() = Some(stop.clone());
    let (p, s) = (port.clone(), shared.clone());
    let current = move |peer: IpAddr| {
        let spec = p.spec.load();
        match &spec.kind {
            Kind::Shadowsocks { inbound, .. } => s.shadowsocks(inbound).map(|ib| (ib, spec.is_forwarder(peer))),
            _ => None,
        }
    };
    tokio::spawn(ss_udp::run(sock, current, shared.clone(), stop));
    Ok(())
}

async fn handle(tcp: TcpStream, peer: SocketAddr, spec: &PortSpec, ctx: &Arc<EntryCtx>) {
    let _ = tcp.set_nodelay(true);
    let ka = TcpKeepalive::new().with_time(Duration::from_secs(60)).with_interval(Duration::from_secs(15));
    let _ = SockRef::from(&tcp).set_tcp_keepalive(&ka);
    let Ok(local) = tcp.local_addr().map(canonical_addr) else { return };
    // 认证或分流后再定这条连接的网卡字节算谁的。
    let owner = nic::unowned();
    let mut tcp = MeteredTcp::new(tcp, owner.clone(), &ctx.shared.nic);
    let from_relay = spec.is_relay(peer.ip());
    let (source, early, proxied) = if from_relay || spec.is_forwarder(peer.ip()) {
        match timeout(Duration::from_secs(5), read_proxy_header(&mut tcp, peer)).await {
            Ok(Ok(x)) => x,
            _ => return,
        }
    } else {
        (peer, BytesMut::new(), false)
    };
    match &spec.kind {
        // 只有自家中转带头转来的才是 TLS；外部转发带头转来的仍是 Shadowsocks。
        Kind::Shadowsocks { relayed: Some(routes), .. } if proxied && from_relay => tls(tcp, early, source, local, routes, spec, ctx, &owner).await,
        Kind::Shadowsocks { inbound, .. } => {
            if let Some(ib) = ctx.shared.shadowsocks(inbound) {
                shadowsocks::serve_tcp(Prefixed::new(early.freeze(), tcp), source, ib, ctx.shared.clone(), &owner).await;
            }
        }
        Kind::Tsubasa { .. } => {}
        Kind::Forward(up) => forward(tcp, early, source, local, up, &spec.line, ctx, &owner).await,
        Kind::Tls(routes) => tls(tcp, early, source, local, routes, spec, ctx, &owner).await,
    }
}

/// 读可选的 PROXY v2 头。只对可信来源调用；没有头时按对端地址算。第三项表示有没有头。
async fn read_proxy_header(tcp: &mut MeteredTcp, peer: SocketAddr) -> io::Result<(SocketAddr, BytesMut, bool)> {
    let mut buf = BytesMut::with_capacity(512);
    loop {
        match proxy_protocol::parse(&buf) {
            Parsed::Incomplete => {
                if tcp.read_buf(&mut buf).await? == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
            }
            Parsed::Absent => return Ok((peer, buf, false)),
            Parsed::Malformed => return Err(io::ErrorKind::InvalidData.into()),
            Parsed::Header { source, len } => {
                let rest = buf.split_off(len);
                return Ok((source.map(canonical_addr).unwrap_or(peer), rest, true));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn tls(
    mut tcp: MeteredTcp,
    mut buf: BytesMut,
    source: SocketAddr,
    local: SocketAddr,
    routes: &Routes,
    spec: &PortSpec,
    ctx: &Arc<EntryCtx>,
    owner: &Owner,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    buf.reserve(2048);
    let name = loop {
        match sni::peek(&buf) {
            Peek::Incomplete => match timeout_at(deadline, tcp.read_buf(&mut buf)).await {
                Ok(Ok(n)) if n > 0 => {}
                _ => return,
            },
            Peek::Found(name) => break Some(name),
            Peek::NoSni => break None,
            // 明文 HTTP 打到 TLS 端口：像普通网站一样回一个页面。
            Peek::NotTls => return http::serve_fallback(Prefixed::new(buf.freeze(), tcp)).await,
        }
    };
    let Some(action) = routes.find(name.as_deref()) else { return };
    match action {
        Action::Passthrough(up) => forward(tcp, buf, source, local, up, &spec.line, ctx, owner).await,
        Action::Anytls(tag) => {
            let Ok(Ok(mut conn)) = timeout_at(deadline, ctx.tls.accept(Prefixed::new(buf.freeze(), tcp))).await else {
                return;
            };
            let Some(inbound) = ctx.shared.anytls(tag) else {
                return http::serve_fallback(conn).await;
            };
            match timeout(Duration::from_secs(10), anytls::authenticate(&mut conn, &inbound)).await {
                Ok(Ok(Auth::Ok(account))) => {
                    nic::assign(owner, &account.counters.nic);
                    anytls::run(conn, account, source, inbound, ctx.shared.clone()).await
                }
                Ok(Ok(Auth::Fallback(head))) => http::serve_fallback(Prefixed::new(head, conn)).await,
                _ => {}
            }
        }
        Action::Nyx(tag) => {
            let Ok(Ok(conn)) = timeout_at(deadline, ctx.tls.accept(Prefixed::new(buf.freeze(), tcp))).await else {
                return;
            };
            let Some(inbound) = ctx.shared.nyx(tag) else {
                return http::serve_fallback(conn).await;
            };
            let Some(exporter) = nyx::export_tls_keying_material(&conn) else {
                return http::serve_fallback(conn).await;
            };
            nyx::run(conn, exporter, source, inbound, ctx.shared.clone(), owner).await;
        }
        Action::Http(upstream) => {
            let Ok(Ok(conn)) = timeout_at(deadline, ctx.tls.accept(Prefixed::new(buf.freeze(), tcp))).await else {
                return;
            };
            http::serve_proxy(conn, upstream.clone(), source.ip(), ctx.http.clone()).await;
        }
    }
}

/// 原样转给上游，可选地先写 PROXY v2 头告知客户端地址。
#[allow(clippy::too_many_arguments)]
async fn forward(
    tcp: MeteredTcp,
    early: BytesMut,
    source: SocketAddr,
    local: SocketAddr,
    up: &Upstream,
    line: &LineCounters,
    ctx: &Arc<EntryCtx>,
    owner: &Owner,
) {
    // 中转线路两侧的网卡字节都记在线路名下；没标线路的（端口转发）算"其他"。
    let remote_owner = match &up.line {
        Some(tag) => {
            let nic = ctx.shared.nic.line(tag);
            nic::assign(owner, &nic);
            nic::owned(&nic)
        }
        None => nic::unowned(),
    };
    let Ok(Ok(remote)) = timeout(Duration::from_secs(15), ctx.shared.egress.connect_upstream(&up.addr)).await else {
        return;
    };
    let mut remote = MeteredTcp::new(remote, remote_owner, &ctx.shared.nic);
    let mut head = if up.proxy_protocol { proxy_protocol::encode(source, local) } else { Vec::new() };
    head.extend_from_slice(&early);
    if !head.is_empty() && remote.write_all(&head).await.is_err() {
        return;
    }
    line.up.fetch_add(early.len() as u64, Relaxed);
    relay(tcp, remote, Meter::Line(line), ctx.shared.idle(), std::future::pending()).await;
}

/// 端口上的在线连接计数，任务被取消时也能减回去。
struct Live<'a>(&'a std::sync::atomic::AtomicU32);

impl<'a> Live<'a> {
    fn new(c: &'a std::sync::atomic::AtomicU32) -> Self {
        c.fetch_add(1, AcqRel);
        Self(c)
    }
}

impl Drop for Live<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, AcqRel);
    }
}
