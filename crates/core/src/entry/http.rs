//! TLS 之后的 HTTP：认证失败时的普通网页，以及面板等站点的反向代理。

use std::convert::Infallible;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::header::{self, HeaderMap, HeaderName, HeaderValue};
use hyper::service::service_fn;
use hyper::upgrade::OnUpgrade;
use hyper::{Request, Response, StatusCode, Uri, Version};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::timeout;

type Body = BoxBody<Bytes, hyper::Error>;

fn server() -> Builder<TokioExecutor> {
    let mut b = Builder::new(TokioExecutor::new());
    b.http1().timer(TokioTimer::new()).header_read_timeout(Duration::from_secs(30));
    b.http2().timer(TokioTimer::new()).keep_alive_interval(Duration::from_secs(30));
    b
}

const NOT_FOUND: &str = "<html>\r\n<head><title>404 Not Found</title></head>\r\n<body>\r\n<center><h1>404 Not Found</h1></center>\r\n<hr><center>nginx</center>\r\n</body>\r\n</html>\r\n";

fn page(status: StatusCode, body: &'static str) -> Response<Body> {
    let mut r = Response::new(Full::new(Bytes::from_static(body.as_bytes())).map_err(|n| match n {}).boxed());
    *r.status_mut() = status;
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html"));
    r.headers_mut().insert(header::SERVER, HeaderValue::from_static("nginx"));
    r
}

/// 像一个没有内容的网站那样回应，最多保持一分钟。
pub(crate) async fn serve_fallback<S>(io: S)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let svc = service_fn(|_req: Request<Incoming>| async { Ok::<_, Infallible>(page(StatusCode::NOT_FOUND, NOT_FOUND)) });
    let _ = timeout(Duration::from_secs(60), server().serve_connection(TokioIo::new(io), svc)).await;
}

/// 反向代理用的 HTTP 客户端，所有站点共用连接池。
pub(crate) struct Upstreams {
    client: Client<HttpConnector, Incoming>,
}

impl Upstreams {
    pub fn new() -> Self {
        let mut c = HttpConnector::new();
        c.set_nodelay(true);
        c.set_connect_timeout(Some(Duration::from_secs(10)));
        Self { client: Client::builder(TokioExecutor::new()).pool_idle_timeout(Duration::from_secs(60)).build(c) }
    }
}

pub(crate) async fn serve_proxy<S>(io: S, upstream: Arc<str>, client_ip: IpAddr, ups: Arc<Upstreams>)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let svc = service_fn(move |req| forward(req, upstream.clone(), client_ip, ups.clone()));
    let _ = server().serve_connection_with_upgrades(TokioIo::new(io), svc).await;
}

/// 逐跳头，不能转发给下一跳。
const HOP_BY_HOP: [HeaderName; 8] = [
    header::CONNECTION,
    HeaderName::from_static("proxy-connection"),
    HeaderName::from_static("keep-alive"),
    header::TE,
    header::TRAILER,
    header::TRANSFER_ENCODING,
    header::PROXY_AUTHENTICATE,
    header::PROXY_AUTHORIZATION,
];

fn strip_hop_by_hop(h: &mut HeaderMap, keep_upgrade: bool) {
    let listed: Vec<HeaderName> = h
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|n| HeaderName::from_bytes(n.trim().as_bytes()).ok())
        .collect();
    let upgrade = h.get(header::UPGRADE).cloned();
    for n in HOP_BY_HOP.iter().chain(&listed) {
        h.remove(n);
    }
    h.remove(header::UPGRADE);
    if keep_upgrade && let Some(u) = upgrade {
        h.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
        h.insert(header::UPGRADE, u);
    }
}

fn is_upgrade(h: &HeaderMap) -> bool {
    h.contains_key(header::UPGRADE)
        && h.get_all(header::CONNECTION).iter().filter_map(|v| v.to_str().ok()).any(|v| v.split(',').any(|t| t.trim().eq_ignore_ascii_case("upgrade")))
}

async fn forward(req: Request<Incoming>, upstream: Arc<str>, client_ip: IpAddr, ups: Arc<Upstreams>) -> Result<Response<Body>, Infallible> {
    let (mut parts, body) = req.into_parts();
    let upgrading = is_upgrade(&parts.headers);
    let client_upgrade = parts.extensions.remove::<OnUpgrade>();

    let host = parts.headers.get(header::HOST).cloned().or_else(|| parts.uri.authority().and_then(|a| HeaderValue::from_str(a.as_str()).ok()));
    let pq = parts.uri.path_and_query().map_or("/", |p| p.as_str());
    let Ok(uri) = format!("http://{upstream}{pq}").parse::<Uri>() else {
        return Ok(page(StatusCode::BAD_REQUEST, ""));
    };
    parts.uri = uri;
    parts.version = Version::HTTP_11;
    strip_hop_by_hop(&mut parts.headers, upgrading);
    let h = &mut parts.headers;
    if let Some(host) = &host {
        h.insert(header::HOST, host.clone());
        h.insert(HeaderName::from_static("x-forwarded-host"), host.clone());
    }
    // 客户端发来的同名头不可信，直接覆盖。
    let ip = HeaderValue::from_str(&client_ip.to_string()).expect("IP 是合法头值");
    h.insert(HeaderName::from_static("x-forwarded-for"), ip.clone());
    h.insert(HeaderName::from_static("x-real-ip"), ip);
    h.insert(HeaderName::from_static("x-forwarded-proto"), HeaderValue::from_static("https"));

    let mut resp = match ups.client.request(Request::from_parts(parts, body)).await {
        Ok(r) => r,
        Err(e) => {
            tracing::debug!("反向代理到 {upstream} 失败: {e}");
            return Ok(page(StatusCode::BAD_GATEWAY, ""));
        }
    };
    if resp.status() == StatusCode::SWITCHING_PROTOCOLS {
        let upstream_upgrade = hyper::upgrade::on(&mut resp);
        if let Some(client_upgrade) = client_upgrade {
            tokio::spawn(async move {
                if let (Ok(a), Ok(b)) = tokio::join!(client_upgrade, upstream_upgrade) {
                    let _ = tokio::io::copy_bidirectional(&mut TokioIo::new(a), &mut TokioIo::new(b)).await;
                }
            });
        }
    } else {
        strip_hop_by_hop(resp.headers_mut(), false);
    }
    Ok(resp.map(|b| b.boxed()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hop_by_hop_headers_are_removed() {
        let mut h = HeaderMap::new();
        h.insert(header::CONNECTION, HeaderValue::from_static("keep-alive, x-secret"));
        h.insert(HeaderName::from_static("x-secret"), HeaderValue::from_static("1"));
        h.insert(header::TRANSFER_ENCODING, HeaderValue::from_static("chunked"));
        h.insert(header::COOKIE, HeaderValue::from_static("a=b"));
        strip_hop_by_hop(&mut h, false);
        assert_eq!(h.len(), 1);
        assert!(h.contains_key(header::COOKIE));

        let mut h = HeaderMap::new();
        h.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
        h.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
        assert!(is_upgrade(&h));
        strip_hop_by_hop(&mut h, true);
        assert_eq!(h.get(header::UPGRADE).unwrap(), "websocket");
        assert_eq!(h.get(header::CONNECTION).unwrap(), "upgrade");
    }
}
