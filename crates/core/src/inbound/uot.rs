//! AnyTLS 流里承载的 UDP（UDP-over-TCP）。一个流就是一个 UDP 会话。

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use tokio::io::AsyncWrite;
use tokio::time::timeout;
use tunnel_proto::addr::Target;
use tunnel_proto::anytls::HEADER;
use tunnel_proto::anytls::server::{Stream, StreamWriter};
use tunnel_proto::uot::{self, Version};

use crate::state::Shared;
use crate::udp::{self, HEADROOM};
use crate::users::Lease;

struct Up<W>(Stream<W>, Option<Target>);

impl<W: AsyncWrite + Unpin + Send + 'static> udp::Source for Up<W> {
    async fn recv(&mut self) -> Option<(Option<Target>, Bytes)> {
        let mut payload = Vec::new();
        let target = uot::read_packet(&mut self.0, self.1.as_ref(), &mut payload).await.ok()?;
        Some((target, payload.into()))
    }
}

struct Down<'a, W> {
    writer: &'a StreamWriter<W>,
    /// 固定目标的会话，包头里不带来源。
    fixed: bool,
}

impl<W: AsyncWrite + Unpin + Send + 'static> udp::Sink for Down<'_, W> {
    async fn send(&self, from: SocketAddr, mut packet: BytesMut) -> io::Result<()> {
        let from = Target::from(from);
        let mut head = Vec::with_capacity(HEADROOM);
        uot::put_packet_header(&mut head, (!self.fixed).then_some(&from), (packet.len() - HEADROOM) as u16);
        let start = HEADROOM - HEADER - head.len();
        packet[start + HEADER..HEADROOM].copy_from_slice(&head);
        self.writer.send_prefixed(&mut packet[start..]).await
    }
}

pub(crate) async fn serve<W>(mut s: Stream<W>, v: Version, lease: Lease, source: SocketAddr, shared: Arc<Shared>)
where
    W: AsyncWrite + Unpin + Send + 'static,
{
    let writer = s.writer();
    if let Ok(Ok(fixed)) = timeout(Duration::from_secs(10), uot::read_request(&mut s, v)).await {
        let down = Down { writer: &writer, fixed: fixed.is_some() };
        let idle = shared.idle().min(shared.tuning.load().udp_idle);
        udp::relay(Up(s, fixed.clone()), down, fixed, &lease, source, idle, &shared).await;
    }
    let _ = writer.finish().await;
}
