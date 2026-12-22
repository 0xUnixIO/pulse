//! AnyTLS 入站：TLS 已由入口层终止，这里认证用户并处理会话里的每个流。

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use pulse_api::report::{Network, Outcome};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::time::{sleep, timeout};
use tunnel_proto::addr::{self, SOCKS};
use tunnel_proto::anytls::AUTH_LEN;
use tunnel_proto::anytls::server::{self, Options, Stream};
use tunnel_proto::uot;

use crate::nic::{self, MeteredTcp};
use crate::outbound::DialError;
use crate::relay::relay_anytls;
use crate::state::Shared;
use crate::users::Account;

pub(crate) struct AnytlsInbound {
    pub opts: Options,
    /// sha256(密码) → 账号。
    pub users: HashMap<[u8; 32], Arc<Account>>,
}

pub(crate) enum Auth {
    Ok(Arc<Account>),
    /// 不是本入站的用户。读到的字节交给普通网站逻辑回应，让探测者看到的只是一个网站。
    Fallback(Vec<u8>),
}

/// HTTP 请求的开头。合法用户的前 4 字节是密码哈希，撞上的概率可以忽略。
fn looks_like_http(b: &[u8]) -> bool {
    const METHODS: [&[u8; 4]; 10] = [b"GET ", b"POST", b"HEAD", b"PUT ", b"DELE", b"OPTI", b"PATC", b"CONN", b"TRAC", b"PRI "];
    METHODS.iter().any(|m| b == *m)
}

/// 认证头的格式在 tunnel-proto 里；这里只决定认不出时交给网站。
pub(crate) async fn authenticate<S: AsyncRead + Unpin>(conn: &mut S, inbound: &AnytlsInbound) -> io::Result<Auth> {
    let mut head = [0u8; AUTH_LEN];
    // 先看 4 字节：是普通 HTTP 请求就不再等满认证头，短请求也能马上交给网站。
    conn.read_exact(&mut head[..4]).await?;
    if looks_like_http(&head[..4]) {
        return Ok(Auth::Fallback(head[..4].to_vec()));
    }
    conn.read_exact(&mut head[4..]).await?;
    let (hash, padding) = server::parse_auth(&head);
    let Some(account) = inbound.users.get(&hash) else {
        return Ok(Auth::Fallback(head.to_vec()));
    };
    server::skip_padding(conn, padding).await?;
    Ok(Auth::Ok(account.clone()))
}

/// 运行一条已认证的连接，直到它关闭、用户被踢或账号作废。
pub(crate) async fn run<S>(conn: S, account: Arc<Account>, source: SocketAddr, inbound: Arc<AnytlsInbound>, shared: Arc<Shared>)
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (r, w) = tokio::io::split(conn);
    let ended = account.ended_for_session();
    let session = server::serve(
        r,
        w,
        &inbound.opts,
        |_| {},
        |stream| {
            tokio::spawn(handle_stream(stream, account.clone(), source, shared.clone()));
        },
    );
    tokio::select! {
        _ = session => {}
        _ = ended => {}
    }
}

/// 客户端等待 SYNACK 的上限是 3 秒。连接目标慢于这个时间时先确认，免得客户端断掉整条连接。
const EARLY_ACK: Duration = Duration::from_secs(1);

async fn handle_stream<W>(mut s: Stream<W>, account: Arc<Account>, source: SocketAddr, shared: Arc<Shared>)
where
    W: AsyncWrite + Unpin + Send + 'static,
{
    let writer = s.writer();
    let target = match timeout(Duration::from_secs(10), addr::read(&mut s, SOCKS)).await {
        Ok(Ok(t)) => t,
        other => {
            tracing::debug!(stream = s.id(), "读目标地址失败: {other:?}");
            let _ = writer.finish().await;
            return;
        }
    };
    let lease = match account.admit(source.ip()) {
        Ok(l) => l,
        Err(e) => {
            shared.access.record(&account, Network::Tcp, source, target.to_string(), None, Outcome::Rejected(e.to_string()));
            let _ = writer.reject(&e.to_string()).await;
            let _ = writer.finish().await;
            return;
        }
    };
    if let Some(v) = uot::detect(&target) {
        if writer.accept().await.is_ok() {
            crate::inbound::uot::serve(s, writer, v, lease, source, shared).await;
        }
        return;
    }

    let mut dial = pin!(shared.egress.connect(&target));
    let mut acked = false;
    let result = tokio::select! {
        r = &mut dial => r,
        _ = sleep(EARLY_ACK) => {
            acked = writer.accept().await.is_ok();
            dial.await
        }
    };
    match result {
        Ok((remote, addr)) => {
            shared.access.record(&account, Network::Tcp, source, target.to_string(), Some(addr.ip()), Outcome::Ok);
            if !acked && writer.accept().await.is_err() {
                return;
            }
            let remote = MeteredTcp::new(remote, nic::owned(&account.counters.nic), &shared.nic);
            let end = relay_anytls(s, remote, &lease, shared.idle(), lease.ended()).await;
            tracing::debug!(%target, ?end, "流结束");
        }
        Err(e) => {
            let outcome = match e {
                DialError::Blocked => Outcome::Blocked,
                ref e => Outcome::Failed(e.to_string()),
            };
            shared.access.record(&account, Network::Tcp, source, target.to_string(), None, outcome);
            if !acked {
                let _ = writer.reject(&e.to_string()).await;
            }
            let _ = writer.finish().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_methods_are_recognised() {
        assert!(looks_like_http(b"GET "));
        assert!(looks_like_http(b"PRI "));
        assert!(!looks_like_http(b"GETX"));
        assert!(!looks_like_http(&[0x9f, 0x86, 0xd0, 0x81]));
    }
}
