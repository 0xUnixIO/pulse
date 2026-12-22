//! Nyx 入站：TLS 已由入口层终止，这里绑定 TLS Exporter、校验动态 HTTP 凭证并复用多路流。

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::{Buf, Bytes, BytesMut};
use pulse_api::report::{Network, Outcome};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio::sync::{Mutex, mpsc};
use tokio::time::{sleep, timeout};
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
    let writer = Arc::new(Mutex::new(writer));
    let mut streams: HashMap<u32, mpsc::Sender<Bytes>> = HashMap::new();
    let ended = account.ended_for_session();
    tokio::pin!(ended);

    loop {
        tokio::select! {
            _ = &mut ended => break,
            res = reader.recv() => match res {
                Ok(frame) => {
                    let sid = frame.stream_id;
                    if frame.flags == FLAG_FIN {
                        streams.remove(&sid);
                        continue;
                    }
                    if let Some(tx) = streams.get(&sid) {
                        if !frame.payload.is_empty() && tx.send(Bytes::copy_from_slice(frame.payload)).await.is_err() {
                            streams.remove(&sid);
                        }
                    } else {
                        let (tx, rx) = mpsc::channel(64);
                        if !frame.payload.is_empty() {
                            let _ = tx.send(Bytes::copy_from_slice(frame.payload)).await;
                        }
                        streams.insert(sid, tx);
                        tokio::spawn(handle_stream(sid, rx, writer.clone(), account.clone(), source, shared.clone()));
                    }
                }
                Err(_) => break,
            }
        }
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
    writer: Arc<Mutex<NyxWriter<W>>>,
}

impl<W: AsyncWrite + Unpin + Send> StreamSink for NyxStreamSink<W> {
    async fn send_prefixed(&self, buf: &mut [u8]) -> io::Result<()> {
        let mut w = self.writer.lock().await;
        w.send_data(self.id, &buf[HEADER..]).await.map_err(io::Error::other)?;
        w.flush().await.map_err(io::Error::other)
    }

    async fn finish(&self) {
        let mut w = self.writer.lock().await;
        if w.send_fin(self.id).await.is_ok() {
            let _ = w.flush().await;
        }
    }
}

async fn handle_stream<W>(
    stream_id: u32,
    rx: mpsc::Receiver<Bytes>,
    writer: Arc<Mutex<NyxWriter<W>>>,
    account: Arc<Account>,
    source: SocketAddr,
    shared: Arc<Shared>,
) where
    W: AsyncWrite + Unpin + Send + 'static,
{
    let sink = NyxStreamSink { id: stream_id, writer };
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
                    if tokio::io::AsyncWriteExt::write_all(&mut up_w, &buf[..n]).await.is_err() {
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
                    let mut w = sink.writer.lock().await;
                    if w.send_data(stream_id, &buf[..n]).await.is_err() || w.flush().await.is_err() {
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
