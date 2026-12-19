//! 客户端连接的读取包装，两个作用：
//!
//! 1. 把已经读出来的字节放回流的开头，让后续处理（TLS 握手、HTTP、Shadowsocks）像什么都没读过一样。
//! 2. 小读取走缓冲：SS2022 解密每块先读 18 字节长度、再读数据，rustls 每次只读 4 KB；
//!    直接读套接字时一块小数据就要两三次系统调用。这里一次从套接字读进最多 [`FILL`] 字节，
//!    之后的小读取从内存里取。大读取（不小于 [`FILL`]）照旧直接读套接字，不多拷一次。
//!
//! 缓冲只在套接字真有数据时才存在：套接字没数据（`Pending`）时这次分配的内存立刻还回去，
//! 读空了也不留，所以空闲连接不占缓冲。

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use bytes::{Buf, Bytes, BytesMut};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// 一次从套接字最多读进多少。
pub(crate) const FILL: usize = 64 * 1024;

pub(crate) struct Prefixed<S> {
    /// 已读出、还没交给调用方的字节：开头放回的数据，或上次缓冲读剩下的。
    pending: Bytes,
    inner: S,
}

impl<S> Prefixed<S> {
    pub fn new(prefix: impl Into<Bytes>, inner: S) -> Self {
        Self { pending: prefix.into(), inner }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Prefixed<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        if self.pending.is_empty() {
            if buf.remaining() >= FILL {
                return Pin::new(&mut self.inner).poll_read(cx, buf);
            }
            let mut fill = BytesMut::with_capacity(FILL);
            if ready!(tokio_util::io::poll_read_buf(Pin::new(&mut self.inner), cx, &mut fill))? == 0 {
                return Poll::Ready(Ok(()));
            }
            self.pending = fill.freeze();
        }
        let n = self.pending.len().min(buf.remaining());
        buf.put_slice(&self.pending[..n]);
        self.pending.advance(n);
        if self.pending.is_empty() {
            // 读空了就把整块内存还回去，不让剩下的几个字节拖住 64 KB。
            self.pending = Bytes::new();
        }
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Prefixed<S> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

    #[tokio::test]
    async fn replays_prefix_then_reads_inner() {
        let (mut a, b) = duplex(64);
        a.write_all(b" world").await.unwrap();
        drop(a);
        let mut p = Prefixed::new(&b"hello"[..], b);
        let mut s = String::new();
        p.read_to_string(&mut s).await.unwrap();
        assert_eq!(s, "hello world");
    }

    /// 记录底层被读了几次、每次给了多大的缓冲。
    struct Counting<R> {
        inner: R,
        reads: Arc<AtomicUsize>,
        largest: Arc<AtomicUsize>,
    }

    impl<R: AsyncRead + Unpin> AsyncRead for Counting<R> {
        fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
            self.reads.fetch_add(1, Relaxed);
            self.largest.fetch_max(buf.remaining(), Relaxed);
            Pin::new(&mut self.inner).poll_read(cx, buf)
        }
    }

    #[tokio::test]
    async fn small_reads_are_served_from_one_socket_read() {
        let (mut a, b) = duplex(1 << 20);
        let data: Vec<u8> = (0..40_000u32).map(|i| i as u8).collect();
        a.write_all(&data).await.unwrap();
        let reads = Arc::new(AtomicUsize::new(0));
        let mut p = Prefixed::new(Bytes::new(), Counting { inner: b, reads: reads.clone(), largest: Arc::new(AtomicUsize::new(0)) });
        // 像 SS2022 解密那样交替读 18 字节和 4 KB
        let mut got = Vec::new();
        while got.len() < data.len() {
            let want = if got.len() % 2 == 0 { 18 } else { 4096 }.min(data.len() - got.len());
            let mut chunk = vec![0; want];
            p.read_exact(&mut chunk).await.unwrap();
            got.extend_from_slice(&chunk);
        }
        assert_eq!(got, data);
        assert_eq!(reads.load(Relaxed), 1, "40 KB 小读取只应碰一次套接字");
    }

    #[tokio::test]
    async fn large_reads_go_straight_to_the_socket_and_idle_holds_nothing() {
        let (mut a, b) = duplex(1 << 20);
        let largest = Arc::new(AtomicUsize::new(0));
        let mut p = Prefixed::new(Bytes::new(), Counting { inner: b, reads: Arc::new(AtomicUsize::new(0)), largest: largest.clone() });
        a.write_all(&[7; 100]).await.unwrap();
        let mut big = vec![0; FILL];
        assert_eq!(p.read(&mut big).await.unwrap(), 100);
        assert_eq!(largest.load(Relaxed), FILL, "大读取直接用调用方的缓冲");
        assert!(p.pending.is_empty());
        // 小读取读空以后不留缓冲
        a.write_all(&[1, 2, 3]).await.unwrap();
        let mut small = [0; 8];
        assert_eq!(p.read(&mut small).await.unwrap(), 3);
        assert!(p.pending.is_empty());
        // 没数据时这次的分配不留下来
        let idle = tokio::time::timeout(std::time::Duration::from_millis(20), p.read(&mut small)).await;
        assert!(idle.is_err(), "没数据时应在等待");
        assert!(p.pending.is_empty());
        drop(a);
        assert_eq!(p.read(&mut small).await.unwrap(), 0);
    }
}
