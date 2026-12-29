//! Nyx 入站：TLS 已由入口层终止，这里绑定 TLS Exporter、校验动态 HTTP 凭证并复用多路流。

use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::{Buf, Bytes, BytesMut};
use pulse_api::report::{Network, Outcome};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{Mutex, mpsc};
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;
use tunnel_proto::addr::{self, SOCKS};
use tunnel_proto::anytls::HEADER;
use tunnel_proto::nyx::session::{NyxSession, NyxWriter};
use tunnel_proto::nyx::{FLAG_FIN, MAX_HTTP_HEADER_LEN, PaddingPolicy, ReplayCache, current_epoch, verify_http_handshake};
use tunnel_proto::uot;

use crate::entry::http;
use crate::entry::prefixed::Prefixed;
use crate::inbound::uot::StreamSink;
use crate::nic::{self, MeteredTcp, Owner};
use crate::outbound::DialError;
use crate::state::Shared;
use crate::users::{Account, Dir};

const NYX_EXPORTER_LABEL: &[u8] = b"EXPORTER-nyx-channel-binding";

pub(crate) struct NyxInbound {
    pub header_name: String,
    pub replay: Arc<ReplayCache>,
    /// (用户密码原文, 账号)
    pub users: Vec<(Vec<u8>, Arc<Account>)>,
}

/// 从已建立的 TLS 服务端流导出 32 字节信道绑定材料。
pub(crate) fn export_tls_keying_material<S>(conn: &tokio_rustls::server::TlsStream<S>) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    conn.get_ref().1.export_keying_material(&mut out, NYX_EXPORTER_LABEL, None).ok()?;
    Some(out)
}

/// 认证并运行 Nyx 会话；认证失败时原样回落到普通网站。
pub(crate) async fn run<S>(mut conn: S, exporter: [u8; 32], source: SocketAddr, inbound: Arc<NyxInbound>, shared: Arc<Shared>, owner: &Owner)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut buf = BytesMut::with_capacity(1024);
    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() >= MAX_HTTP_HEADER_LEN {
            return http::serve_fallback(Prefixed::new(buf.freeze(), conn)).await;
        }
        let prev = buf.len();
        buf.resize(prev + 512, 0);
        match timeout(Duration::from_secs(10), conn.read(&mut buf[prev..])).await {
            Ok(Ok(n)) if n > 0 => buf.truncate(prev + n),
            _ => {
                buf.truncate(prev);
                return http::serve_fallback(Prefixed::new(buf.freeze(), conn)).await;
            }
        }
    };

    let now = current_epoch();
    let probe_replay = ReplayCache::new(5);
    let matched =
        inbound.users.iter().find(|(psk, _)| verify_http_handshake(psk, &exporter, &inbound.header_name, &buf[..header_end], now, &probe_replay).is_some());
    let Some((psk, account)) = matched else {
        return http::serve_fallback(Prefixed::new(buf.freeze(), conn)).await;
    };
    let account = account.clone();
    let psk = psk.clone();

    let Ok(session) =
        NyxSession::accept(Prefixed::new(buf.freeze(), conn), &psk, &exporter, &inbound.header_name, &inbound.replay, PaddingPolicy::default()).await
    else {
        return;
    };

    nic::assign(owner, &account.counters.nic);

    let (mut reader, writer) = session.into_split();
    let tx = NyxTx { writer: Arc::new(Mutex::new(writer)), dead: CancellationToken::new() };
    let mut streams = Streams::default();
    let read = async {
        while let Ok(frame) = reader.recv().await {
            let sid = frame.stream_id;
            if frame.flags == FLAG_FIN {
                streams.close(sid);
                continue;
            }
            let data = Bytes::copy_from_slice(frame.payload);
            if streams.open.contains_key(&sid) {
                streams.push(sid, data).await;
            } else if !streams.closed.contains(&sid) {
                if !streams.has_room() {
                    streams.close(sid);
                    let tx = tx.clone();
                    tokio::spawn(async move { tx.fin(sid).await });
                    continue;
                }
                let (to, rx) = mpsc::channel(STREAM_QUEUE);
                let reset = CancellationToken::new();
                streams.open.insert(sid, Entry { tx: to, reset: reset.clone() });
                streams.push(sid, data).await;
                let (tx, account, shared) = (tx.clone(), account.clone(), shared.clone());
                tokio::spawn(async move {
                    let sink = NyxStreamSink { id: sid, tx: tx.clone() };
                    tokio::select! {
                        _ = handle_stream(sink, rx, account, source, shared) => {}
                        _ = reset.cancelled() => tx.fin(sid).await,
                    }
                });
            }
            // 流已经结束、数据还在路上：丢掉，不能当成新流的目标地址
        }
    };
    tokio::select! {
        _ = account.ended_for_session() => {}
        _ = tx.dead.cancelled() => {}
        _ = read => {}
    }
}

/// 每条流最多积压多少块上行数据。
const STREAM_QUEUE: usize = 64;
/// 协议没有单流流量控制，积压满了只能停下来等，同一连接上的其他流也跟着等。
/// 还有别的流时，这么久一块都不消化就重置它；只有它一条时多等一会儿。
const STALL_SHARED: Duration = Duration::from_secs(5);
const STALL_ALONE: Duration = Duration::from_secs(30);
/// 单次写连接的时限，防止对端不收数据时一直占着。
const WRITE_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_STREAMS: usize = 1024;
/// 记住多少条刚结束的流。迟到的数据只会在一个往返左右内到达。
const REMEMBER_CLOSED: usize = 4096;

struct Entry {
    tx: mpsc::Sender<Bytes>,
    reset: CancellationToken,
}

/// 一条连接上的流。只有读循环访问，所以不需要锁。
#[derive(Default)]
struct Streams {
    open: HashMap<u32, Entry>,
    closed: HashSet<u32>,
    closed_order: VecDeque<u32>,
}

impl Streams {
    fn close(&mut self, id: u32) {
        self.open.remove(&id);
        if self.closed.insert(id) {
            self.closed_order.push_back(id);
            if self.closed_order.len() > REMEMBER_CLOSED
                && let Some(old) = self.closed_order.pop_front()
            {
                self.closed.remove(&old);
            }
        }
    }

    /// 清掉节点这边已经结束的流：客户端不一定会再回结束帧。
    fn sweep(&mut self) {
        let ended: Vec<u32> = self.open.iter().filter(|(_, e)| e.tx.is_closed()).map(|(&id, _)| id).collect();
        for id in ended {
            self.close(id);
        }
    }

    fn has_room(&mut self) -> bool {
        if self.open.len() >= MAX_STREAMS {
            self.sweep();
        }
        self.open.len() < MAX_STREAMS
    }

    async fn push(&mut self, id: u32, data: Bytes) {
        let Some(e) = self.open.get(&id) else { return };
        if data.is_empty() {
            return;
        }
        let data = match e.tx.try_send(data) {
            Ok(()) => return,
            Err(TrySendError::Closed(_)) => return self.close(id),
            Err(TrySendError::Full(data)) => data,
        };
        self.sweep();
        let patience = if self.open.len() <= 1 { STALL_ALONE } else { STALL_SHARED };
        let Some(e) = self.open.get(&id) else { return };
        match timeout(patience, e.tx.send(data)).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => self.close(id),
            Err(_) => {
                e.reset.cancel();
                self.close(id);
            }
        }
    }
}

/// 连接的下行方向，各条流共用。
struct NyxTx<W> {
    writer: Arc<Mutex<NyxWriter<W>>>,
    /// 写超时或出错，整条连接作废。
    dead: CancellationToken,
}

impl<W> Clone for NyxTx<W> {
    fn clone(&self) -> Self {
        Self { writer: self.writer.clone(), dead: self.dead.clone() }
    }
}

impl<W: AsyncWrite + Unpin> NyxTx<W> {
    async fn data(&self, id: u32, data: &[u8]) -> io::Result<()> {
        self.write(id, Some(data)).await
    }

    async fn fin(&self, id: u32) {
        let _ = self.write(id, None).await;
    }

    async fn write(&self, id: u32, data: Option<&[u8]>) -> io::Result<()> {
        let mut w = self.writer.lock().await;
        if self.dead.is_cancelled() {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let done = timeout(WRITE_TIMEOUT, async {
            match data {
                Some(d) => w.send_data(id, d).await?,
                None => w.send_fin(id).await?,
            }
            w.flush().await
        })
        .await;
        let done = match done {
            Ok(r) => r.map_err(io::Error::other),
            Err(_) => Err(io::ErrorKind::TimedOut.into()),
        };
        if done.is_err() {
            self.dead.cancel();
        }
        done
    }
}

/// 将 Nyx 多路复用的单条流适配为 `AsyncRead`。
struct NyxStreamIo {
    rx: mpsc::Receiver<Bytes>,
    pending: Bytes,
    eof: bool,
}

impl AsyncRead for NyxStreamIo {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        if self.eof {
            return Poll::Ready(Ok(()));
        }
        while self.pending.is_empty() {
            match self.rx.poll_recv(cx) {
                Poll::Ready(Some(chunk)) => self.pending = chunk,
                Poll::Ready(None) => {
                    self.eof = true;
                    return Poll::Ready(Ok(()));
                }
                Poll::Pending => return Poll::Pending,
            }
        }
        let n = buf.remaining().min(self.pending.len());
        buf.put_slice(&self.pending[..n]);
        self.pending.advance(n);
        Poll::Ready(Ok(()))
    }
}

struct NyxStreamSink<W> {
    id: u32,
    tx: NyxTx<W>,
}

impl<W: AsyncWrite + Unpin + Send> StreamSink for NyxStreamSink<W> {
    async fn send_prefixed(&self, buf: &mut [u8]) -> io::Result<()> {
        self.tx.data(self.id, &buf[HEADER..]).await
    }

    async fn finish(&self) {
        self.tx.fin(self.id).await
    }
}

async fn handle_stream<W>(sink: NyxStreamSink<W>, rx: mpsc::Receiver<Bytes>, account: Arc<Account>, source: SocketAddr, shared: Arc<Shared>)
where
    W: AsyncWrite + Unpin + Send + 'static,
{
    let mut stream_rx = NyxStreamIo { rx, pending: Bytes::new(), eof: false };
    let target = match timeout(Duration::from_secs(10), addr::read(&mut stream_rx, SOCKS)).await {
        Ok(Ok(t)) => t,
        _ => {
            sink.finish().await;
            return;
        }
    };

    let lease = match account.admit(source.ip()) {
        Ok(l) => l,
        Err(e) => {
            shared.access.record(&account, Network::Tcp, source, target.to_string(), None, Outcome::Rejected(e.to_string()));
            sink.finish().await;
            return;
        }
    };

    if let Some(v) = uot::detect(&target) {
        crate::inbound::uot::serve(stream_rx, sink, v, lease, source, shared).await;
        return;
    }

    let mut dial = std::pin::pin!(shared.egress.connect(&target));
    let result = tokio::select! {
        r = &mut dial => r,
        _ = sleep(Duration::from_secs(10)) => return sink.finish().await,
    };

    let (upstream, remote) = match result {
        Ok(x) => x,
        Err(e) => {
            shared.access.record(&account, Network::Tcp, source, target.to_string(), None, outcome(&e));
            sink.finish().await;
            return;
        }
    };

    shared.access.record(&account, Network::Tcp, source, target.to_string(), Some(remote.ip()), Outcome::Ok);
    let mut upstream = MeteredTcp::new(upstream, nic::owned(&account.counters.nic), &shared.nic);
    let (mut up_r, mut up_w) = tokio::io::split(&mut upstream);

    let c2s = async {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            match timeout(shared.idle(), stream_rx.read(&mut buf)).await {
                Ok(Ok(0)) | Err(_) => break,
                Ok(Ok(n)) => {
                    lease.charge(Dir::Up, n).await;
                    // 目标一直不收，连接断了之后也不能永远等下去
                    if !matches!(timeout(shared.idle(), tokio::io::AsyncWriteExt::write_all(&mut up_w, &buf[..n])).await, Ok(Ok(()))) {
                        break;
                    }
                }
                Ok(Err(_)) => break,
            }
        }
        let _ = tokio::io::AsyncWriteExt::shutdown(&mut up_w).await;
    };

    let s2c = async {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            match timeout(shared.idle(), up_r.read(&mut buf)).await {
                Ok(Ok(0)) | Err(_) => break,
                Ok(Ok(n)) => {
                    lease.charge(Dir::Down, n).await;
                    if sink.tx.data(sink.id, &buf[..n]).await.is_err() {
                        break;
                    }
                }
                Ok(Err(_)) => break,
            }
        }
        sink.finish().await;
    };

    // 会话结束只会停掉读的一侧，下行要在用户被踢或停用时自己停
    tokio::select! {
        _ = async { tokio::join!(c2s, s2c) } => {}
        _ = lease.ended() => sink.finish().await,
    }
}

fn outcome(e: &DialError) -> Outcome {
    match e {
        DialError::Blocked => Outcome::Blocked,
        _ => Outcome::Failed(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::Instant;

    fn open(s: &mut Streams, id: u32) -> (mpsc::Receiver<Bytes>, CancellationToken) {
        let (tx, rx) = mpsc::channel(STREAM_QUEUE);
        let reset = CancellationToken::new();
        s.open.insert(id, Entry { tx, reset: reset.clone() });
        (rx, reset)
    }

    async fn fill(s: &mut Streams, id: u32) {
        for _ in 0..STREAM_QUEUE {
            s.push(id, Bytes::from_static(b"x")).await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stuck_stream_is_reset_sooner_when_others_wait() {
        for (others, patience) in [(false, STALL_ALONE), (true, STALL_SHARED)] {
            let mut s = Streams::default();
            let (_rx, reset) = open(&mut s, 1);
            let _other = others.then(|| open(&mut s, 2));
            fill(&mut s, 1).await;
            let begin = Instant::now();
            s.push(1, Bytes::from_static(b"x")).await;
            assert_eq!(begin.elapsed().as_secs(), patience.as_secs());
            assert!(reset.is_cancelled() && s.closed.contains(&1) && !s.open.contains_key(&1));
            assert_eq!(s.open.contains_key(&2), others);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn slow_stream_that_moves_is_kept() {
        let mut s = Streams::default();
        let (mut rx, reset) = open(&mut s, 1);
        fill(&mut s, 1).await;
        tokio::spawn(async move {
            loop {
                sleep(Duration::from_secs(20)).await;
                if rx.recv().await.is_none() {
                    break;
                }
            }
        });
        for _ in 0..10 {
            s.push(1, Bytes::from_static(b"x")).await;
        }
        assert!(!reset.is_cancelled() && s.open.contains_key(&1));
    }

    #[test]
    fn ended_streams_make_room_and_are_remembered_for_a_while() {
        let mut s = Streams::default();
        let mut live: Vec<_> = (0..MAX_STREAMS as u32).map(|id| open(&mut s, id)).collect();
        assert!(!s.has_room());
        live.remove(0);
        assert!(s.has_room() && s.closed.contains(&0));
        for id in 0..REMEMBER_CLOSED as u32 + 10 {
            s.close(1_000_000 + id);
        }
        assert_eq!((s.closed.len(), s.closed_order.len()), (REMEMBER_CLOSED, REMEMBER_CLOSED));
    }
}
