//! 前端页面：构建产物编进程序里，升级只换一个文件。带扩展名的路径按文件返回，
//! 其余路径都返回 index.html，由前端路由处理。

use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "../../web/panel/dist"]
#[allow_missing = true]
struct Dist;

const CSP: &str = "script-src 'self'; object-src 'none'; base-uri 'self'; frame-ancestors 'none'";

pub async fn serve(method: Method, uri: Uri) -> Response {
    let path = uri.path();
    if path.starts_with("/v1/") {
        return (StatusCode::NOT_FOUND, "404 page not found\n").into_response();
    }
    let file = path.trim_start_matches('/');
    let has_ext = std::path::Path::new(file).extension().is_some();
    if has_ext
        && !file.contains("..")
        && let Some(body) = load(file)
    {
        let mime = mime_guess::from_path(file).first_or_octet_stream();
        let mut h = security_headers();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_str(mime.as_ref()).unwrap_or(HeaderValue::from_static("application/octet-stream")));
        if file != "index.html" {
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable"));
        }
        return (h, body).into_response();
    }
    if method != Method::GET && method != Method::HEAD {
        return (StatusCode::METHOD_NOT_ALLOWED, "method not allowed\n").into_response();
    }
    let Some(index) = load("index.html") else {
        return (StatusCode::NOT_FOUND, "前端未构建\n").into_response();
    };
    let mut h = security_headers();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    (h, index).into_response()
}

fn load(file: &str) -> Option<std::borrow::Cow<'static, [u8]>> {
    Dist::get(file).map(|f| f.data)
}

fn security_headers() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("content-security-policy", HeaderValue::from_static(CSP));
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    h.insert("referrer-policy", HeaderValue::from_static("strict-origin-when-cross-origin"));
    h
}
