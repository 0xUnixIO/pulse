//! 面板端口：同一个端口既接明文 HTTP（网页、接口、订阅，经本机入口或直连），
//! 也接节点的长连接（TLS）。看第一个字节区分：TLS 握手以 0x16 开头，HTTP 请求以字母开头。

use std::net::SocketAddr;
use std::time::Duration;

use axum::Router;
use axum::extract::ConnectInfo;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto;
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

/// 节点长连接的处理入口：拿到原始 TCP 连接，自己做 TLS。
pub type NodeHandler = std::sync::Arc<dyn Fn(TcpStream, SocketAddr) + Send + Sync>;

pub async fn serve(listener: TcpListener, app: Router, nodes: Option<NodeHandler>, stop: CancellationToken) {
    loop {
        let (stream, peer) = tokio::select! {
            _ = stop.cancelled() => return,
            r = listener.accept() => match r {
                Ok(x) => x,
                Err(e) => {
                    tracing::warn!("accept 失败: {e}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                }
            },
        };
        let _ = stream.set_nodelay(true);
        let app = app.clone();
        let nodes = nodes.clone();
        tokio::spawn(async move {
            let mut first = [0u8; 1];
            let peeked = tokio::time::timeout(Duration::from_secs(30), stream.peek(&mut first)).await;
            if !matches!(peeked, Ok(Ok(1))) {
                return;
            }
            if first[0] == 0x16 {
                match nodes {
                    Some(h) => h(stream, peer),
                    None => tracing::debug!(%peer, "收到 TLS 连接，但节点通道未开启"),
                }
                return;
            }
            serve_http(stream, peer, app).await;
        });
    }
}

async fn serve_http(stream: TcpStream, peer: SocketAddr, app: Router) {
    let svc = hyper::service::service_fn(move |mut req: hyper::Request<hyper::body::Incoming>| {
        req.extensions_mut().insert(ConnectInfo(peer));
        let mut app = app.clone();
        async move { tower::Service::call(&mut app, req.map(axum::body::Body::new)).await }
    });
    let _ = auto::Builder::new(TokioExecutor::new()).serve_connection_with_upgrades(TokioIo::new(stream), svc).await;
}
