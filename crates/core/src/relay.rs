//! 双向转发与计量。
//!
//! 缓冲只在真有数据可读时才分配，读完写完就释放：空闲连接不占缓冲内存，
//! 一万条连接里大多数时候只有少数在传数据。

use std::future::{Future, poll_fn};
use std::io;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};
use std::task::Poll;
use std::time::Duration;

use bytes::{BufMut, Bytes, BytesMut};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::time::{Instant, sleep_until};
use tunnel_proto::anytls::HEADER;
use tunnel_proto::anytls::server::Stream;

use crate::users::{Dir, Lease};

/// 第一次读用的缓冲大小，正好放下一个最大的 TLS 记录。
const CHUNK: usize = 16 * 1024;
/// 一次转发最多攒多少字节再写出；也是 AnyTLS 一帧能装的最大数据量。
pub(crate) const GATHER: usize = tunnel_proto::anytls::MAX_PAYLOAD;

/// 一侧关闭后，另一侧最多再空闲多久。
pub(crate) const HALF_CLOSE_IDLE: Duration = Duration::from_secs(10);

/// 读一块数据，返回的缓冲前 `headroom` 字节留空给帧头。长度等于 `headroom` 表示对端已关闭。
///
/// 读到数据后，把已经到了的后续数据也一并收下（最多 [`GATHER`] 字节），合成一次写出：
/// 客户端常常每次只写几 KB，SS2022 每次写都是一个加密块，逐块转发就是逐块一次系统调用。
/// 只收已经到了的，不等，所以不增加延迟。
pub(crate) async fn read_chunk<R: AsyncRead + Unpin + ?Sized>(r: &mut R, headroom: usize) -> io::Result<BytesMut> {
    poll_fn(|cx| {
        // 每次轮询现分配、先分配小的：没数据时这块内存立刻还回去，空等不占内存。
        let limit = headroom + GATHER;
        let mut buf = BytesMut::with_capacity(headroom + CHUNK);
        buf.put_bytes(0, headroom);
        match poll_read_upto(r, cx, &mut buf, limit) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
            Poll::Ready(Ok(0)) => return Poll::Ready(Ok(buf)),
            Poll::Ready(Ok(_)) => {}
        }
        // 出错或读到结尾也先停：已经收下的数据照常交出去，下次读时再遇到。
        while buf.len() < limit {
            if buf.capacity() == buf.len() {
                buf.reserve(limit - buf.len());
            }
            match poll_read_upto(r, cx, &mut buf, limit) {
                Poll::Ready(Ok(n)) if n > 0 => {}
                _ => break,
            }
        }
        Poll::Ready(Ok(buf))
    })
    .await
}

/// 往 `buf` 里读，总长不超过 `limit`。
fn poll_read_upto<R: AsyncRead + Unpin + ?Sized>(r: &mut R, cx: &mut std::task::Context<'_>, buf: &mut BytesMut, limit: usize) -> Poll<io::Result<usize>> {
    let mut take = tokio::io::AsyncReadExt::take(&mut *r, (limit - buf.len()) as u64);
    tokio_util::io::poll_read_buf(Pin::new(&mut take), cx, buf)
}

/// 中转线路的计数（中转看不到用户）。
#[derive(Default)]
pub(crate) struct LineCounters {
    pub up: AtomicU64,
    pub down: AtomicU64,
    pub connections: AtomicU32,
}

pub(crate) enum Meter<'a> {
    User(&'a Lease),
    Line(&'a LineCounters),
}

impl Meter<'_> {
    async fn charge(&self, dir: Dir, n: usize) {
        match self {
            Meter::User(l) => l.charge(dir, n).await,
            Meter::Line(c) => {
                let counter = if dir == Dir::Up { &c.up } else { &c.down };
                counter.fetch_add(n as u64, Relaxed);
            }
        }
    }
}

/// 最近一次有数据通过的时刻。
pub(crate) struct Activity {
    base: Instant,
    last_ms: AtomicU64,
}

impl Activity {
    pub fn new() -> Self {
        Self { base: Instant::now(), last_ms: AtomicU64::new(0) }
    }

    pub fn touch(&self) {
        self.last_ms.store(self.base.elapsed().as_millis() as u64, Relaxed);
    }

    /// 连续 `limit` 没有数据时返回。
    pub async fn idle(&self, limit: Duration) {
        loop {
            let deadline = self.base + Duration::from_millis(self.last_ms.load(Relaxed)) + limit;
            if Instant::now() >= deadline {
                return;
            }
            sleep_until(deadline).await;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    /// 双方都正常关闭。
    Done,
    Idle,
    /// 用户被踢、账号作废或配置撤掉了这条连接。
    Cancelled,
    Error,
}

/// 两个字节流之间双向转发，支持半关闭。`a` 是客户端一侧。
pub(crate) async fn relay<A, B>(a: A, b: B, meter: Meter<'_>, idle: Duration, cancelled: impl Future<Output = ()>) -> End
where
    A: AsyncRead + AsyncWrite + Unpin,
    B: AsyncRead + AsyncWrite + Unpin,
{
    let (mut ar, mut aw) = tokio::io::split(a);
    let (mut br, mut bw) = tokio::io::split(b);
    let act = Activity::new();
    let mut up = pin!(pump(&mut ar, &mut bw, Dir::Up, &meter, &act));
    let mut down = pin!(pump(&mut br, &mut aw, Dir::Down, &meter, &act));
    let mut cancelled = pin!(cancelled);
    let (mut up_done, mut down_done) = (false, false);
    let mut limit = idle;
    loop {
        tokio::select! {
            r = &mut up, if !up_done => {
                if r.is_err() { return End::Error; }
                up_done = true;
                limit = HALF_CLOSE_IDLE;
            }
            r = &mut down, if !down_done => {
                if r.is_err() { return End::Error; }
                down_done = true;
                limit = HALF_CLOSE_IDLE;
            }
            _ = act.idle(limit) => return End::Idle,
            _ = &mut cancelled => return End::Cancelled,
        }
        if up_done && down_done {
            return End::Done;
        }
    }
}

async fn pump<R, W>(r: &mut R, w: &mut W, dir: Dir, meter: &Meter<'_>, act: &Activity) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    loop {
        let buf = read_chunk(r, 0).await?;
        if buf.is_empty() {
            return w.shutdown().await;
        }
        act.touch();
        meter.charge(dir, buf.len()).await;
        w.write_all(&buf).await?;
        act.touch();
    }
}

/// 把已经到了的后续帧和 `first` 合成一块（不等，最多约 [`GATHER`] 字节），一次写给目标。
/// 客户端每次写都是一帧，逐帧写就是逐帧一次系统调用。
fn gather_frames<W>(first: Bytes, stream: &mut Stream<W>) -> Bytes {
    let Some(next) = stream.try_chunk() else { return first };
    let mut buf = BytesMut::with_capacity(GATHER.max(first.len() + next.len()));
    buf.extend_from_slice(&first);
    buf.extend_from_slice(&next);
    while buf.len() < GATHER {
        let Some(more) = stream.try_chunk() else { break };
        buf.extend_from_slice(&more);
    }
    buf.freeze()
}

/// AnyTLS 流与目标之间转发。AnyTLS 没有半关闭，任何一侧结束整个流就结束。
pub(crate) async fn relay_anytls<W, B>(mut stream: Stream<W>, remote: B, lease: &Lease, idle: Duration, cancelled: impl Future<Output = ()>) -> End
where
    W: AsyncWrite + Unpin,
    B: AsyncRead + AsyncWrite + Unpin,
{
    let writer = stream.writer();
    let (mut rr, mut rw) = tokio::io::split(remote);
    let act = Activity::new();
    let up = async {
        while let Some(first) = stream.chunk().await {
            let chunk = gather_frames(first, &mut stream);
            act.touch();
            lease.charge(Dir::Up, chunk.len()).await;
            rw.write_all(&chunk).await?;
            act.touch();
        }
        io::Result::Ok(())
    };
    let down = async {
        loop {
            let mut buf = read_chunk(&mut rr, HEADER).await?;
            if buf.len() == HEADER {
                return io::Result::Ok(());
            }
            act.touch();
            lease.charge(Dir::Down, buf.len() - HEADER).await;
            writer.send_prefixed(&mut buf).await?;
            act.touch();
        }
    };
    let end = tokio::select! {
        r = up => {
            tracing::trace!(stream = writer.id(), "客户端侧结束: {r:?}");
            if r.is_ok() { End::Done } else { End::Error }
        }
        r = down => {
            tracing::trace!(stream = writer.id(), "目标侧结束: {r:?}");
            if r.is_ok() { End::Done } else { End::Error }
        }
        _ = act.idle(idle) => End::Idle,
        _ = cancelled => End::Cancelled,
    };
    let _ = tokio::time::timeout(Duration::from_secs(5), writer.finish()).await;
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, duplex};

    #[tokio::test]
    async fn half_close_lets_the_other_side_finish() {
        let (mut client, a) = duplex(1024);
        let (b, mut server) = duplex(1024);
        let counters = LineCounters::default();
        let t = async {
            client.write_all(b"request").await.unwrap();
            client.shutdown().await.unwrap();
            let mut req = vec![0; 7];
            server.read_exact(&mut req).await.unwrap();
            assert_eq!(server.read(&mut [0; 1]).await.unwrap(), 0, "上游应收到 EOF");
            server.write_all(b"response").await.unwrap();
            server.shutdown().await.unwrap();
            let mut resp = Vec::new();
            client.read_to_end(&mut resp).await.unwrap();
            assert_eq!(resp, b"response");
        };
        let (end, ()) = tokio::join!(relay(a, b, Meter::Line(&counters), Duration::from_secs(60), std::future::pending()), t);
        assert_eq!(end, End::Done);
        assert_eq!((counters.up.load(Relaxed), counters.down.load(Relaxed)), (7, 8));
    }

    #[tokio::test(start_paused = true)]
    async fn idle_connections_are_closed() {
        let (_client, a) = duplex(1024);
        let (b, _server) = duplex(1024);
        let counters = LineCounters::default();
        let start = Instant::now();
        let end = relay(a, b, Meter::Line(&counters), Duration::from_secs(300), std::future::pending()).await;
        assert_eq!(end, End::Idle);
        assert!(start.elapsed() >= Duration::from_secs(300));
    }

    #[tokio::test]
    async fn cancellation_stops_relay() {
        let (_client, a) = duplex(1024);
        let (b, _server) = duplex(1024);
        let counters = LineCounters::default();
        let end = relay(a, b, Meter::Line(&counters), Duration::from_secs(300), async {}).await;
        assert_eq!(end, End::Cancelled);
    }

    /// 每次读只给一小块（像对端一次次的小写入），没有数据时挂起。
    struct Drip(std::collections::VecDeque<Vec<u8>>);
    impl AsyncRead for Drip {
        fn poll_read(mut self: Pin<&mut Self>, _: &mut std::task::Context<'_>, buf: &mut tokio::io::ReadBuf<'_>) -> Poll<io::Result<()>> {
            let Some(b) = self.0.pop_front() else { return Poll::Pending };
            let n = b.len().min(buf.remaining());
            buf.put_slice(&b[..n]);
            if n < b.len() {
                self.0.push_front(b[n..].to_vec());
            }
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn read_chunk_gathers_what_has_arrived_without_waiting() {
        let data: Vec<u8> = (0..40 * 4096u32).map(|i| (i / 7) as u8).collect();
        let mut r = Drip(data.chunks(4096).map(<[u8]>::to_vec).collect());
        let mut got = Vec::new();
        for want in [GATHER, GATHER, data.len() - 2 * GATHER] {
            let b = read_chunk(&mut r, HEADER).await.unwrap();
            assert_eq!(b.len() - HEADER, want, "攒到 GATHER 为止，不超过 AnyTLS 一帧");
            got.extend_from_slice(&b[HEADER..]);
        }
        assert_eq!(got, data, "顺序和内容不变");
        // 只到了一小块时立刻交出，不等后面的
        let mut r = Drip([b"hi".to_vec()].into());
        let b = tokio::time::timeout(Duration::from_secs(1), read_chunk(&mut r, 0)).await.unwrap().unwrap();
        assert_eq!(&b[..], b"hi");
    }

    #[tokio::test]
    async fn read_chunk_reserves_headroom() {
        let (mut x, mut y) = duplex(64);
        x.write_all(b"abc").await.unwrap();
        let b = read_chunk(&mut y, HEADER).await.unwrap();
        assert_eq!(&b[HEADER..], b"abc");
        drop(x);
        assert_eq!(read_chunk(&mut y, HEADER).await.unwrap().len(), HEADER);
    }
}
