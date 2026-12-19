//! 网卡层计量：每条连接在本机网卡上实际收发了多少字节，记到用户或中转线路名下。
//!
//! 代理里传的数据（[`crate::users::Counters`] 的 `up`/`down`）不含 TCP/IP 包头、确认包、重传、握手，
//! 也不含客户端一侧的 TLS 和协议封装。网卡和服务商的流量计费看的是这些全加起来的量。
//! TCP 连接从内核读 `TCP_INFO`（已发字节含重传、收到的字节、收发段数），段数乘包头大小补上包头；
//! UDP 按包长加包头。只有 Linux 能读到这些计数，别的系统上一律为 0。
//!
//! 接受连接时还不知道是谁的，认证或分流后再定归属（[`Owner`]）；一直没定的
//! （探测、认证失败、反代面板等）记到"其他"。

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::os::fd::{AsRawFd, RawFd};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, OnceLock, Weak};
use std::task::{Context, Poll};
use std::time::Duration;

use parking_lot::Mutex;

use pulse_api::report::NicBytes;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::time::Instant;

use crate::users::UserState;

/// 这台机器能不能测。
pub(crate) const MEASURED: bool = cfg!(target_os = "linux");

/// 以太网帧头。网卡计数（`/sys/class/net/*/statistics`）含它，不含前导码和校验。
const ETH: u64 = 14;

/// 连接建立后这么久还没定归属，就把已有的字节先记到"其他"。
const OWNER_GRACE: Duration = Duration::from_secs(30);

/// 累计的网卡字节。
#[derive(Default)]
pub(crate) struct NicCounters {
    rx: AtomicU64,
    tx: AtomicU64,
    /// 账号的计数：记账时同时按线路倍率扣用户余量（与面板计费同一个规则）。线路和"其他"没有。
    bill: Mutex<Option<(Weak<UserState>, f64)>>,
}

impl NicCounters {
    pub fn add(&self, rx: u64, tx: u64) {
        if rx > 0 {
            self.rx.fetch_add(rx, Relaxed);
        }
        if tx > 0 {
            self.tx.fetch_add(tx, Relaxed);
        }
        if rx + tx > 0
            && let Some((user, rate)) = &*self.bill.lock()
            && let Some(user) = user.upgrade()
        {
            user.charge_budget(((rx + tx) as f64 * rate).ceil() as u64);
        }
    }

    /// 之后记的字节扣 `user` 的余量，每字节乘 `rate`。账号重建（倍率或用户变了）时改指向。
    pub fn bill_to(&self, user: &Arc<UserState>, rate: f64) {
        *self.bill.lock() = Some((Arc::downgrade(user), rate));
    }

    pub fn load(&self) -> NicBytes {
        NicBytes { rx: self.rx.load(Relaxed), tx: self.tx.load(Relaxed) }
    }

    /// 收到一个 UDP 包。
    pub fn udp_rx(&self, payload: usize, peer: SocketAddr) {
        if MEASURED {
            self.add(udp_bytes(payload, peer), 0);
        }
    }

    /// 发出一个 UDP 包。
    pub fn udp_tx(&self, payload: usize, peer: SocketAddr) {
        if MEASURED {
            self.add(0, udp_bytes(payload, peer));
        }
    }
}

/// 一个 UDP 包在网卡上的字节：载荷 + UDP 头 + IP 头 + 帧头。`peer` 要是规范化后的地址（映射的 IPv4 算 IPv4）。
pub(crate) fn udp_bytes(payload: usize, peer: SocketAddr) -> u64 {
    payload as u64 + 8 + ip_header(peer) + ETH
}

fn ip_header(peer: SocketAddr) -> u64 {
    let v4 = match peer {
        SocketAddr::V4(_) => true,
        SocketAddr::V6(a) => a.ip().to_ipv4_mapped().is_some(),
    };
    if v4 { 20 } else { 40 }
}

/// 一条连接的字节记到谁名下，定了就不再改。
pub(crate) type Owner = Arc<OnceLock<Arc<NicCounters>>>;

/// 还没定归属。
pub(crate) fn unowned() -> Owner {
    Arc::default()
}

/// 一开始就知道归属（例如发往目标的连接）。
pub(crate) fn owned(to: &Arc<NicCounters>) -> Owner {
    let o = unowned();
    let _ = o.set(to.clone());
    o
}

/// 记到 `to` 名下。已经定过的不变。
pub(crate) fn assign(owner: &Owner, to: &Arc<NicCounters>) {
    let _ = owner.set(to.clone());
}

/// 内核里一条 TCP 连接到目前为止在网卡上的收发量。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Totals {
    rx: u64,
    tx: u64,
}

/// 节点的网卡计量：所有在用的 TCP 连接、没有归属的字节、中转线路的字节。
#[derive(Default)]
pub(crate) struct Nic {
    /// 不属于任何用户或线路的连接（探测、认证失败、反代面板等）。
    pub other: Arc<NicCounters>,
    /// 中转线路，按中转入站标签。线路撤掉后也保留，累计值不能倒退。
    lines: Mutex<HashMap<Arc<str>, Arc<NicCounters>>>,
    /// 在用的连接。连接关闭前先从这里移除、读最后一次，`sample_all` 持锁读内核计数，
    /// 所以这里的 fd 在被读时一定还开着，不会读到被复用的 fd。
    sockets: Mutex<HashMap<u64, Tracked>>,
    next_id: AtomicU64,
}

/// 一条在用连接的计量状态。
struct Tracked {
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fd: RawFd,
    owner: Owner,
    /// 每段的包头（帧头 + IP + TCP，不含时间戳选项）。
    header: u64,
    /// 已经记过账的部分。
    done: Totals,
    opened: Instant,
}

impl Nic {
    /// 中转线路 `tag` 的计数，没有就建一个。
    pub fn line(&self, tag: &str) -> Arc<NicCounters> {
        self.lines.lock().entry(tag.into()).or_default().clone()
    }

    pub fn lines(&self) -> Vec<(String, NicBytes)> {
        self.lines.lock().iter().map(|(t, c)| (t.to_string(), c.load())).collect()
    }

    /// 读所有在用连接的内核计数，把新增部分记账。上报用量前调用，报告里的数就截止到此刻。
    pub fn sample_all(&self) {
        if MEASURED {
            let mut sockets = self.sockets.lock();
            for t in sockets.values_mut() {
                t.sample(&self.other, false);
            }
        }
    }

    #[cfg(test)]
    pub fn tracked(&self) -> usize {
        self.sockets.lock().len()
    }
}

impl Tracked {
    /// `last` 为真时（连接要关了）把还没发出去的数据也算上，关闭后内核会继续发完。
    fn sample(&mut self, other: &Arc<NicCounters>, last: bool) {
        let to = match self.owner.get() {
            Some(o) => o,
            None if last || self.opened.elapsed() >= OWNER_GRACE => other,
            // 还在等认证，先不记，免得握手的字节落到"其他"。
            None => return,
        };
        let Some(info) = sys::tcp_info(self.fd) else { return };
        let header = self.header + if info.timestamps { 12 } else { 0 };
        let mut now = Totals { rx: info.bytes_received + info.segs_in * header, tx: info.bytes_sent + info.segs_out * header };
        if last && info.notsent > 0 {
            let segs = info.notsent.div_ceil(info.mss.max(536));
            now.tx += info.notsent + segs * header;
        }
        // 计数只增不减；万一读到更小的值（不该发生）就跳过这次。
        if now.rx >= self.done.rx && now.tx >= self.done.tx {
            to.add(now.rx - self.done.rx, now.tx - self.done.tx);
            self.done = now;
        }
    }
}

/// 带网卡计量的 TCP 连接。读写原样转给内部连接，不额外做事；计数在 [`Nic::sample_all`] 和关闭时读。
pub(crate) struct MeteredTcp {
    inner: TcpStream,
    id: u64,
    nic: Arc<Nic>,
}

impl MeteredTcp {
    pub fn new(inner: TcpStream, owner: Owner, nic: &Arc<Nic>) -> Self {
        let id = nic.next_id.fetch_add(1, Relaxed);
        if MEASURED {
            let ip = inner.peer_addr().map_or(20, ip_header);
            let tracked = Tracked { fd: inner.as_raw_fd(), owner, header: ETH + ip + 20, done: Totals::default(), opened: Instant::now() };
            nic.sockets.lock().insert(id, tracked);
        }
        Self { inner, id, nic: nic.clone() }
    }
}

impl Drop for MeteredTcp {
    fn drop(&mut self) {
        // 先移出登记、读最后一次，然后 `inner` 才关闭。
        if MEASURED {
            let tracked = self.nic.sockets.lock().remove(&self.id);
            if let Some(mut t) = tracked {
                t.sample(&self.nic.other, true);
            }
        }
    }
}

impl AsyncRead for MeteredTcp {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for MeteredTcp {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_write_vectored(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bufs: &[io::IoSlice<'_>]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// 从内核读到的一条连接的计数。
#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct Info {
    bytes_sent: u64,
    bytes_received: u64,
    segs_out: u64,
    segs_in: u64,
    /// 写进了内核还没发出去的字节。
    notsent: u64,
    mss: u64,
    timestamps: bool,
}

#[cfg(target_os = "linux")]
mod sys {
    use std::os::fd::RawFd;

    use super::Info;

    /// `TCP_INFO` 里 `tcpi_options` 的时间戳位。
    const TCPI_OPT_TIMESTAMPS: u8 = 1;

    #[allow(unsafe_code)]
    /// `fd` 必须是一条还开着的 TCP 连接（见 [`super::Nic::sockets`]）。
    pub(super) fn tcp_info(fd: RawFd) -> Option<Info> {
        let size = std::mem::size_of::<libc::tcp_info>();
        // SAFETY: tcp_info 只含整数字段，全零是合法值。
        let mut ti: libc::tcp_info = unsafe { std::mem::zeroed() };
        let mut len = size as libc::socklen_t;
        // SAFETY: 传入的是这条连接自己的 fd、一块 `len` 字节的可写内存和它的长度；内核最多写 `len` 字节并回写实际长度。
        let r = unsafe { libc::getsockopt(fd, libc::IPPROTO_TCP, libc::TCP_INFO, (&raw mut ti).cast(), &mut len) };
        // 4.19 之前的内核没有 bytes_sent 等字段，结构比这短。
        if r != 0 || (len as usize) < std::mem::offset_of!(libc::tcp_info, tcpi_bytes_retrans) {
            return None;
        }
        Some(Info {
            bytes_sent: ti.tcpi_bytes_sent,
            bytes_received: ti.tcpi_bytes_received,
            segs_out: ti.tcpi_segs_out.into(),
            segs_in: ti.tcpi_segs_in.into(),
            notsent: ti.tcpi_notsent_bytes.into(),
            mss: ti.tcpi_snd_mss.into(),
            timestamps: ti.tcpi_options & TCPI_OPT_TIMESTAMPS != 0,
        })
    }
}

#[cfg(not(target_os = "linux"))]
mod sys {
    use super::Info;

    pub(super) fn tcp_info(_: std::os::fd::RawFd) -> Option<Info> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn udp_bytes_count_headers_by_family() {
        let v4: SocketAddr = "1.2.3.4:53".parse().unwrap();
        let v6: SocketAddr = "[2001:db8::1]:53".parse().unwrap();
        let mapped: SocketAddr = "[::ffff:1.2.3.4]:53".parse().unwrap();
        assert_eq!(udp_bytes(100, v4), 100 + 8 + 20 + 14);
        assert_eq!(udp_bytes(100, v6), 100 + 8 + 40 + 14);
        assert_eq!(udp_bytes(100, mapped), udp_bytes(100, v4), "映射的 IPv4 在线上是 IPv4 包");
    }

    #[test]
    fn owner_is_set_once() {
        let (a, b) = (Arc::new(NicCounters::default()), Arc::new(NicCounters::default()));
        let o = unowned();
        assign(&o, &a);
        assign(&o, &b);
        assert!(Arc::ptr_eq(o.get().unwrap(), &a));
    }

    /// 真实连接：两端各发一些数据，计数应落在归属名下，并且大于载荷（含包头）。只在 Linux 上有意义。
    #[tokio::test]
    async fn tcp_bytes_go_to_the_owner_with_headers() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let client = tokio::spawn(async move {
            let mut c = TcpStream::connect(addr).await.unwrap();
            c.write_all(&vec![7u8; 300_000]).await.unwrap();
            let mut back = vec![0u8; 100_000];
            c.read_exact(&mut back).await.unwrap();
        });
        let (s, _) = listener.accept().await.unwrap();
        let (user, nic) = (Arc::new(NicCounters::default()), Arc::new(Nic::default()));
        let owner = unowned();
        let mut s = MeteredTcp::new(s, owner.clone(), &nic);
        let mut got = vec![0u8; 300_000];
        s.read_exact(&mut got).await.unwrap();
        assign(&owner, &user);
        // 连接还开着时按需读：上报前的 sample_all 就能看到已经收到的字节
        nic.sample_all();
        if MEASURED {
            assert!(user.load().rx >= 300_000, "{:?}", user.load());
            assert_eq!(nic.tracked(), 1);
        }
        s.write_all(&vec![9u8; 100_000]).await.unwrap();
        client.await.unwrap();
        drop(s);
        assert_eq!(nic.tracked(), 0, "关闭后移出登记");
        let (u, o) = (user.load(), nic.other.load());
        if MEASURED {
            assert!(u.rx >= 300_000 && u.rx < 330_000, "收到 30 万字节加包头: {u:?}");
            assert!(u.tx >= 100_000 && u.tx < 115_000, "发出 10 万字节加包头: {u:?}");
            assert_eq!(o, NicBytes::default(), "认证前的字节也归用户");
        } else {
            assert_eq!((u, o), (NicBytes::default(), NicBytes::default()));
        }
    }

    #[tokio::test]
    async fn unowned_connections_count_as_other() {
        use tokio::io::AsyncWriteExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let client = tokio::spawn(async move {
            let mut c = TcpStream::connect(addr).await.unwrap();
            c.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
        });
        let (s, _) = listener.accept().await.unwrap();
        let nic = Arc::new(Nic::default());
        let mut buf = [0u8; 18];
        let mut s = MeteredTcp::new(s, unowned(), &nic);
        tokio::io::AsyncReadExt::read_exact(&mut s, &mut buf).await.unwrap();
        // 还没定归属、也没过宽限期：先不记
        nic.sample_all();
        assert_eq!(nic.other.load(), NicBytes::default());
        client.await.unwrap();
        drop(s);
        if MEASURED {
            assert!(nic.other.load().rx >= 18, "{:?}", nic.other.load());
        }
    }
}
