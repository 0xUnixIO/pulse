//! 直连出口：解析域名、拦截不允许访问的地址、建立 TCP 连接、开 UDP 套接字。
//!
//! 所有协议的代理流量都从这里出去。拦截在解析之后按实际要连的 IP 判断，
//! 所以用域名指向 127.0.0.1、只给 AAAA 记录等方式绕不过去。

use std::collections::HashSet;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use arc_swap::ArcSwap;
use hickory_resolver::TokioResolver;
use hickory_resolver::config::{LookupIpStrategy, ResolverConfig, ResolverOpts};
use hickory_resolver::name_server::TokioConnectionProvider;
use ipnet::IpNet;
use socket2::{SockRef, TcpKeepalive};
use tokio::net::{TcpSocket, TcpStream, UdpSocket};
use tokio::time::{Instant, timeout};
use tunnel_proto::addr::{Host, Target};

/// 代理用户不能经节点访问的地址：本机、内网、链路本地（含云厂商元数据）、组播和保留段。
static PRIVATE: LazyLock<Vec<IpNet>> = LazyLock::new(|| {
    [
        "0.0.0.0/8",
        "10.0.0.0/8",
        "100.64.0.0/10",
        "127.0.0.0/8",
        "169.254.0.0/16",
        "172.16.0.0/12",
        "192.0.0.0/24",
        "192.0.2.0/24",
        "192.88.99.0/24",
        "192.168.0.0/16",
        "198.18.0.0/15",
        "198.51.100.0/24",
        "203.0.113.0/24",
        "224.0.0.0/3",
        "::/127",
        "fc00::/7",
        "fe80::/10",
        "ff00::/8",
    ]
    .iter()
    .map(|s| s.parse().unwrap())
    .collect()
});

/// 统一成最直接的形式：IPv4 映射地址和 NAT64 前缀里嵌的 IPv4 都还原成 IPv4。
pub(crate) fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return v4.into();
            }
            let s = v6.segments();
            if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return Ipv4Addr::from(((s[6] as u32) << 16) | s[7] as u32).into();
            }
            ip
        }
        v4 => v4,
    }
}

pub(crate) fn canonical_addr(a: SocketAddr) -> SocketAddr {
    SocketAddr::new(canonical(a.ip()), a.port())
}

#[derive(Clone, Debug)]
pub struct EgressOptions {
    /// 拦截内网和本机地址。只有测试会关掉它。
    pub block_private: bool,
    pub connect_timeout: Duration,
    /// 为空时读系统配置（/etc/resolv.conf）。
    pub resolver: Option<ResolverConfig>,
}

impl Default for EgressOptions {
    fn default() -> Self {
        Self { block_private: true, connect_timeout: Duration::from_secs(10), resolver: None }
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum DialError {
    #[error("destination not allowed")]
    Blocked,
    #[error("resolve failed: {0}")]
    Resolve(String),
    #[error("connect failed: {0}")]
    Connect(io::Error),
    #[error("connect timed out")]
    TimedOut,
}

pub(crate) struct Egress {
    resolver: TokioResolver,
    block_private: bool,
    connect_timeout: Duration,
    /// 本机所有接口地址。连自己的公网 IP 走的是回环，绕过公网防火墙，所以同样拦截。
    local: ArcSwap<HashSet<IpAddr>>,
}

impl Egress {
    pub fn new(opts: &EgressOptions) -> Self {
        let provider = TokioConnectionProvider::default();
        let mut builder = match &opts.resolver {
            Some(c) => TokioResolver::builder_with_config(c.clone(), provider),
            None => TokioResolver::builder(provider.clone()).unwrap_or_else(|e| {
                tracing::warn!("读取系统 DNS 配置失败，改用公共 DNS: {e}");
                TokioResolver::builder_with_config(ResolverConfig::cloudflare(), provider)
            }),
        };
        let o: &mut ResolverOpts = builder.options_mut();
        o.ip_strategy = LookupIpStrategy::Ipv4thenIpv6;
        o.timeout = Duration::from_secs(3);
        o.attempts = 2;
        o.cache_size = 8192;
        o.positive_min_ttl = Some(Duration::from_secs(30));
        o.negative_max_ttl = Some(Duration::from_secs(30));
        let egress = Self { resolver: builder.build(), block_private: opts.block_private, connect_timeout: opts.connect_timeout, local: ArcSwap::default() };
        egress.refresh_local_addrs();
        egress
    }

    pub fn refresh_local_addrs(&self) {
        match if_addrs::get_if_addrs() {
            Ok(list) => {
                let set: HashSet<IpAddr> = list.into_iter().map(|i| canonical(i.ip())).collect();
                if **self.local.load() != set {
                    self.local.store(Arc::new(set));
                }
            }
            Err(e) => tracing::warn!("读取本机地址失败: {e}"),
        }
    }

    pub fn is_blocked(&self, ip: IpAddr) -> bool {
        if !self.block_private {
            return false;
        }
        let ip = canonical(ip);
        PRIVATE.iter().any(|n| n.contains(&ip)) || self.local.load().contains(&ip)
    }

    /// 解析出可以连接的地址，IPv4 优先。全被拦截时返回 [`DialError::Blocked`]。
    pub async fn resolve(&self, target: &Target) -> Result<Vec<SocketAddr>, DialError> {
        let ips: Vec<IpAddr> = match &target.host {
            Host::Ip(ip) => vec![*ip],
            Host::Domain(name) => {
                // 结尾加点，避免按 search 域拼接后再查。
                let fqdn = if name.ends_with('.') { name.to_string() } else { format!("{name}.") };
                let lookup = self.resolver.lookup_ip(fqdn).await.map_err(|e| DialError::Resolve(e.to_string()))?;
                lookup.iter().collect()
            }
        };
        let allowed: Vec<SocketAddr> = ips.into_iter().map(canonical).filter(|ip| !self.is_blocked(*ip)).map(|ip| SocketAddr::new(ip, target.port)).collect();
        if allowed.is_empty() {
            return Err(DialError::Blocked);
        }
        Ok(allowed)
    }

    /// 连接代理用户请求的目标。
    pub async fn connect(&self, target: &Target) -> Result<(TcpStream, SocketAddr), DialError> {
        let addrs = self.resolve(target).await?;
        let stream = self.connect_any(&addrs).await?;
        let (local, peer) = (stream.local_addr(), stream.peer_addr());
        if let (Ok(l), Ok(p)) = (&local, &peer)
            && self.block_private
            && canonical(l.ip()) == canonical(p.ip())
        {
            return Err(DialError::Blocked);
        }
        let remote = peer.map(canonical_addr).unwrap_or(addrs[0]);
        Ok((stream, remote))
    }

    /// 连接配置里写的上游（中转落地、面板后端），不做地址拦截。
    pub async fn connect_upstream(&self, upstream: &str) -> Result<TcpStream, DialError> {
        let (host, port) = upstream.rsplit_once(':').ok_or(DialError::Resolve("missing port".into()))?;
        let port: u16 = port.parse().map_err(|_| DialError::Resolve("bad port".into()))?;
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let addrs: Vec<SocketAddr> = match host.parse::<IpAddr>() {
            Ok(ip) => vec![SocketAddr::new(ip, port)],
            Err(_) => {
                let lookup = self.resolver.lookup_ip(host).await.map_err(|e| DialError::Resolve(e.to_string()))?;
                lookup.iter().map(|ip| SocketAddr::new(ip, port)).collect()
            }
        };
        self.connect_any(&addrs).await
    }

    async fn connect_any(&self, addrs: &[SocketAddr]) -> Result<TcpStream, DialError> {
        let deadline = Instant::now() + self.connect_timeout;
        let mut last = DialError::TimedOut;
        let tries = addrs.len().min(4);
        for (i, addr) in addrs.iter().take(tries).enumerate() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            // 给后面的地址留出机会，但每次至少 2 秒。
            let per = (left / (tries - i) as u32).max(Duration::from_secs(2)).min(left);
            match timeout(per, connect_tcp(*addr)).await {
                Ok(Ok(s)) => return Ok(s),
                Ok(Err(e)) => last = DialError::Connect(e),
                Err(_) => last = DialError::TimedOut,
            }
        }
        Err(last)
    }

    /// 给一个 UDP 会话开出口套接字：优先双栈，机器没有 IPv6 时退回 IPv4。
    pub fn udp_socket(&self) -> io::Result<UdpSocket> {
        let dual = (|| {
            let s = socket2::Socket::new(socket2::Domain::IPV6, socket2::Type::DGRAM, Some(socket2::Protocol::UDP))?;
            s.set_only_v6(false)?;
            s.set_nonblocking(true)?;
            s.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)).into())?;
            UdpSocket::from_std(s.into())
        })();
        match dual {
            Ok(s) => Ok(s),
            Err(_) => {
                let s = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
                s.set_nonblocking(true)?;
                UdpSocket::from_std(s)
            }
        }
    }
}

/// 按套接字的地址族调整目标：IPv6 套接字发往 IPv4 要用映射地址。
pub(crate) fn udp_dest(socket_is_v6: bool, to: SocketAddr) -> SocketAddr {
    match (socket_is_v6, to) {
        (true, SocketAddr::V4(v4)) => SocketAddr::new(v4.ip().to_ipv6_mapped().into(), v4.port()),
        _ => to,
    }
}

async fn connect_tcp(addr: SocketAddr) -> io::Result<TcpStream> {
    let s = if addr.is_ipv4() { TcpSocket::new_v4()? } else { TcpSocket::new_v6()? };
    s.set_nodelay(true)?;
    let ka = TcpKeepalive::new().with_time(Duration::from_secs(60)).with_interval(Duration::from_secs(15));
    let _ = SockRef::from(&s).set_tcp_keepalive(&ka);
    s.connect(addr).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn egress() -> Egress {
        Egress::new(&EgressOptions::default())
    }

    #[test]
    fn blocks_private_and_tricky_forms() {
        let e = egress();
        for s in [
            "127.0.0.1",
            "127.8.9.10",
            "::1",
            "::",
            "0.0.0.0",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "64:ff9b::7f00:1",
            "10.1.2.3",
            "172.17.0.2",
            "192.168.1.1",
            "100.100.100.200",
            "169.254.169.254",
            "fd00::1",
            "fe80::1",
            "224.0.0.1",
            "255.255.255.255",
        ] {
            assert!(e.is_blocked(s.parse().unwrap()), "{s} 应被拦截");
        }
        for s in ["1.1.1.1", "8.8.8.8", "172.32.0.1", "100.128.0.1", "2606:4700::1111", "64:ff9b::808:808"] {
            assert!(!e.is_blocked(s.parse().unwrap()), "{s} 不应被拦截");
        }
    }

    #[tokio::test]
    async fn refuses_localhost_names_and_loopback_targets() {
        let e = egress();
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = ln.local_addr().unwrap().port();
        for t in [
            Target::domain("localhost", port).unwrap(),
            Target { host: Host::Ip("127.0.0.1".parse().unwrap()), port },
            Target { host: Host::Ip("::ffff:127.0.0.1".parse().unwrap()), port },
        ] {
            assert!(matches!(e.connect(&t).await, Err(DialError::Blocked)), "{t}");
        }
    }

    #[tokio::test]
    async fn own_interface_addresses_are_blocked() {
        let e = egress();
        let mine: Vec<IpAddr> = e.local.load().iter().copied().filter(|ip| !PRIVATE.iter().any(|n| n.contains(ip))).collect();
        for ip in mine {
            assert!(e.is_blocked(ip), "{ip}");
        }
    }

    #[test]
    fn udp_destinations_follow_socket_family() {
        let v4: SocketAddr = "1.2.3.4:53".parse().unwrap();
        assert_eq!(udp_dest(true, v4), "[::ffff:1.2.3.4]:53".parse().unwrap());
        assert_eq!(udp_dest(false, v4), v4);
    }
}
