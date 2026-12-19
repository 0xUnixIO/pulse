//! HTTP 接口。路径和 JSON 字段与 Go 面板相同，前端不用改。

pub mod announcements;
pub mod audit;
pub mod auth;
pub mod backup;
pub mod billing;
pub mod domains;
pub mod geoip;
pub mod groups;
pub mod inbounds;
pub mod nodes;
pub mod portal;
pub mod runtime;
pub mod shop;
mod spa;
pub mod stats;
pub mod sub;
pub mod system;
pub mod tickets;
pub mod users;

use std::net::{IpAddr, SocketAddr};

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;
use axum::routing::get;
use axum::{Json, Router, middleware};
use serde_json::{Value, json};
use tower_http::compression::CompressionLayer;

use crate::state::AppState;

pub fn router(state: AppState) -> Router {
    // 管理后台接口：都要管理员登录。
    let admin = Router::new()
        .merge(auth::admin_routes())
        .merge(users::routes())
        .merge(groups::routes())
        .merge(stats::routes())
        .merge(portal::routes())
        .merge(shop::routes())
        .merge(billing::routes())
        .merge(tickets::routes())
        .merge(announcements::routes())
        .merge(system::routes())
        .merge(backup::routes())
        .merge(audit::routes())
        .merge(inbounds::routes())
        .merge(nodes::routes())
        .merge(domains::routes())
        .merge(geoip::routes())
        .merge(runtime::routes())
        .route_layer(middleware::from_extractor_with_state::<auth::Admin, _>(state.clone()));
    Router::new()
        .route("/healthz", get(healthz))
        .merge(auth::public_routes())
        .merge(sub::routes())
        .merge(users::public_routes())
        .merge(groups::public_routes())
        .merge(stats::public_routes())
        .merge(portal::public_routes())
        .merge(runtime::public_routes())
        .merge(shop::public_routes())
        .merge(billing::public_routes())
        .merge(tickets::public_routes())
        .merge(announcements::public_routes())
        .merge(system::public_routes())
        .merge(backup::public_routes())
        .merge(audit::public_routes())
        .merge(inbounds::public_routes())
        .merge(nodes::public_routes())
        .merge(domains::public_routes())
        .merge(geoip::public_routes())
        .merge(admin)
        .fallback(spa::serve)
        .layer(CompressionLayer::new())
        .with_state(state)
}

async fn healthz() -> Json<Value> {
    Json(json!({ "service": "pulse-panel", "status": "ok" }))
}

/// 访客的真实 IP。经本机入口转来的请求（来源是本机）看 `X-Real-IP` / `X-Forwarded-For`，
/// 其他直连的请求只认连接的来源地址，头可以伪造。
pub struct ClientIp(pub IpAddr);

impl<S: Send + Sync> FromRequestParts<S> for ClientIp {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip());
        let peer = peer.map(|ip| match ip {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
            v4 => v4,
        });
        let header = |name: &str| parts.headers.get(name).and_then(|v| v.to_str().ok()).and_then(|v| v.split(',').next()).and_then(|v| v.trim().parse().ok());
        let ip = match peer {
            Some(p) if p.is_loopback() => header("x-real-ip").or_else(|| header("x-forwarded-for")).unwrap_or(p),
            Some(p) => p,
            None => IpAddr::from([0, 0, 0, 0]),
        };
        Ok(Self(ip))
    }
}

/// JSON 请求体。格式不对时与 Go 一样回 400 `{"error": "invalid json"}`（axum 自带的 `Json` 回纯文本）。
pub struct JsonBody<T>(pub T);

impl<S: Send + Sync, T: serde::de::DeserializeOwned> axum::extract::FromRequest<S> for JsonBody<T> {
    type Rejection = crate::error::ApiError;

    async fn from_request(req: axum::extract::Request, state: &S) -> Result<Self, Self::Rejection> {
        let bytes = axum::body::Bytes::from_request(req, state).await.map_err(|_| crate::error::ApiError::bad("invalid json"))?;
        serde_json::from_slice(&bytes).map(Self).map_err(|_| crate::error::ApiError::bad("invalid json"))
    }
}
