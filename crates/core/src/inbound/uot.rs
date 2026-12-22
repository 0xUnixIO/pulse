//! AnyTLS 和 Nyx 的流里承载的 UDP（UDP-over-TCP）。一个流就是一个 UDP 会话。

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::timeout;
use tunnel_proto::addr::Target;
use tunnel_proto::anytls::HEADER;
use tunnel_proto::anytls::server::StreamWriter;
use tunnel_proto::uot::{self, Version};

use crate::state::Shared;
use crate::udp::{self, HEADROOM};
use crate::users::Lease;

/// 往客户端的一条流里写。
pub(crate) trait StreamSink: Sync {
    /// `buf` 的前 [`HEADER`] 字节是留给帧头的空位，后面是数据。
    fn send_prefixed(&self, buf: &mut [u8]) -> impl Future<Output = io::Result<()>> + Send;
    fn finish(&self) -> impl Future<Output = ()> + Send;
}

impl<W: AsyncWrite + Unpin + Send> StreamSink for StreamWriter<W> {
    async fn send_prefixed(&self, buf: &mut [u8]) -> io::Result<()> {
        StreamWriter::send_prefixed(self, buf).await
    }

    async fn finish(&self) {
        let _ = StreamWriter::finish(self).await;
    }
}

struct Up<R>(R, Option<Target>);

impl<R: AsyncRead + Unpin + Send> udp::Source for Up<R> {
    async fn recv(&mut self) -> Option<(Option<Target>, Bytes)> {
        let mut payload = Vec::new();
        let target = uot::read_packet(&mut self.0, self.1.as_ref(), &mut payload).await.ok()?;
        Some((target, payload.into()))
    }
}

struct Down<'a, W> {
    writer: &'a W,
    /// 固定目标的会话，包头里不带来源。
    fixed: bool,
}

impl<W: StreamSink> udp::Sink for Down<'_, W> {
    async fn send(&self, from: SocketAddr, mut packet: BytesMut) -> io::Result<()> {
        let from = Target::from(from);
        let mut head = Vec::with_capacity(HEADROOM);
        uot::put_packet_header(&mut head, (!self.fixed).then_some(&from), (packet.len() - HEADROOM) as u16);
        let start = HEADROOM - HEADER - head.len();
        packet[start + HEADER..HEADROOM].copy_from_slice(&head);
        self.writer.send_prefixed(&mut packet[start..]).await
    }
}

pub(crate) async fn serve(mut r: impl AsyncRead + Unpin + Send, w: impl StreamSink, v: Version, lease: Lease, source: SocketAddr, shared: Arc<Shared>) {
    if let Ok(Ok(fixed)) = timeout(Duration::from_secs(10), uot::read_request(&mut r, v)).await {
        let down = Down { writer: &w, fixed: fixed.is_some() };
        let idle = shared.idle().min(shared.tuning.load().udp_idle);
        udp::relay(Up(r, fixed.clone()), down, fixed, &lease, source, idle, &shared).await;
    }
    w.finish().await;
}
