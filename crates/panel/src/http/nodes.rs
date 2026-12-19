//! 节点管理：增删改查、安装令牌。节点上的运行操作（runtime、更新）和日流量不在这里。

use std::collections::HashMap;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Uri, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

use crate::error::{ApiError, ApiResult};
use crate::http::JsonBody;
use crate::http::auth::random_hex;
use crate::model::Node;
use crate::state::AppState;

const DEFAULT_ENROLL_TTL: Duration = Duration::from_secs(3600);
const MAX_ENROLL_TTL: Duration = Duration::from_secs(24 * 3600);
/// 安装脚本（仓库里的 scripts/install.sh）。
const INSTALL_SCRIPT_URL: &str = "https://raw.githubusercontent.com/0xUnixIO/pulse/main/scripts/install.sh";

/// 管理后台接口（要管理员登录）。
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/nodes", get(list).post(create))
        .route("/v1/nodes/{id}", get(show).put(update).delete(remove))
        .route("/v1/nodes/{id}/enroll-token", post(enroll_token))
}

/// 公开接口（不要管理员登录）。
pub fn public_routes() -> Router<AppState> {
    Router::new()
}

fn not_found() -> ApiError {
    ApiError::not_found("node not found")
}

/// 节点 JSON 加上此刻是否在线。
fn with_online(state: &AppState, node: &Node) -> Value {
    let mut v = serde_json::to_value(node).unwrap_or_else(|_| json!({}));
    if let Value::Object(m) = &mut v {
        m.insert("online".into(), Value::Bool(state.hub.is_online(&node.id)));
    }
    v
}

async fn list(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let nodes: Vec<Value> = Node::list(&state.db).await?.iter().map(|n| with_online(&state, n)).collect();
    Ok(Json(json!({ "nodes": nodes })))
}

async fn show(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let node = Node::get(&state.db, &id).await?.ok_or_else(not_found)?;
    Ok(Json(with_online(&state, &node)))
}

/// 请求里出现的字段才改，没出现的保持原值（节点页的编辑表单不带入口端口、面板域名等字段）。
#[derive(Default, Deserialize)]
struct NodeInput {
    name: Option<String>,
    address: Option<String>,
    /// 外层 None 表示没传；Some(None) 表示传了 null，即清除到期时间。
    #[serde(default, deserialize_with = "present")]
    expire_at: Option<Option<String>>,
    panel_url: Option<String>,
    /// 同上：Some(None) 表示清除价格。
    #[serde(default, deserialize_with = "present")]
    price_cents: Option<Option<i64>>,
    price_currency: Option<String>,
    price_period_months: Option<i64>,
    remark: Option<String>,
    disabled: Option<bool>,
    acme_email: Option<String>,
    panel_domain: Option<String>,
    extra_proxies: Option<String>,
    https_port: Option<i64>,
}

/// 公网地址：IP（IPv6 可带方括号）或域名，空表示还没填。
fn valid_address(s: &str) -> bool {
    let host = s.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(s);
    host.is_empty()
        || host.parse::<std::net::IpAddr>().is_ok()
        || host.split('.').all(|l| !l.is_empty() && l.len() <= 63 && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

impl NodeInput {
    fn apply(self, n: &mut Node) -> ApiResult<()> {
        if let Some(v) = self.name {
            n.name = v.trim().to_string();
        }
        if let Some(v) = self.address {
            n.address = v.trim().to_string();
            if !valid_address(&n.address) {
                return Err(ApiError::bad("address must be a host name or IP, without scheme, port or path"));
            }
        }
        if let Some(v) = self.expire_at {
            n.expire_at = match v.as_deref().map(str::trim) {
                None | Some("") => None,
                Some(s) => Some(crate::time::parse(s).ok_or_else(|| ApiError::bad("invalid expire_at"))?),
            };
        }
        if let Some(v) = self.price_cents {
            n.price_cents = v
                .map(|c| {
                    i32::try_from(c).ok().filter(|c| (0..=100_000_000).contains(c)).ok_or_else(|| ApiError::bad("price_cents must be between 0 and 100000000"))
                })
                .transpose()?;
        }
        if let Some(c) = self.price_currency {
            let c = c.trim().to_ascii_uppercase();
            if c.len() != 3 || !c.bytes().all(|b| b.is_ascii_uppercase()) {
                return Err(ApiError::bad("price_currency must be a 3-letter currency code"));
            }
            n.price_currency = c;
        }
        if let Some(m) = self.price_period_months {
            n.price_period_months =
                i32::try_from(m).ok().filter(|m| (1..=120).contains(m)).ok_or_else(|| ApiError::bad("price_period_months must be between 1 and 120"))?;
        }
        if let Some(p) = self.https_port {
            n.https_port = i32::try_from(p).ok().filter(|p| (0..=65535).contains(p)).ok_or_else(|| ApiError::bad("https_port must be between 0 and 65535"))?;
        }
        let set = |dst: &mut String, v: Option<String>| {
            if let Some(v) = v {
                *dst = v.trim().to_string();
            }
        };
        set(&mut n.panel_url, self.panel_url);
        set(&mut n.remark, self.remark);
        set(&mut n.acme_email, self.acme_email);
        set(&mut n.panel_domain, self.panel_domain);
        set(&mut n.extra_proxies, self.extra_proxies);
        if let Some(v) = self.disabled {
            n.disabled = v;
        }
        Ok(())
    }
}

async fn create(State(state): State<AppState>, JsonBody(input): JsonBody<NodeInput>) -> ApiResult<Json<Value>> {
    let mut node = Node { id: crate::ids::next_string(), price_currency: "USD".into(), price_period_months: 1, ..Default::default() };
    input.apply(&mut node)?;
    if node.name.is_empty() {
        return Err(ApiError::bad("name is required"));
    }
    sqlx::query(
        "INSERT INTO nodes (id, name, address, expire_at, panel_url, remark, disabled, acme_email, panel_domain, extra_proxies, https_port,
            price_cents, price_currency, price_period_months)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
    )
    .bind(&node.id)
    .bind(&node.name)
    .bind(&node.address)
    .bind(node.expire_at.map(crate::time::format_secs))
    .bind(&node.panel_url)
    .bind(&node.remark)
    .bind(node.disabled)
    .bind(&node.acme_email)
    .bind(&node.panel_domain)
    .bind(&node.extra_proxies)
    .bind(node.https_port)
    .bind(node.price_cents)
    .bind(&node.price_currency)
    .bind(node.price_period_months)
    .execute(&state.db)
    .await?;
    state.nodes_changed();
    let node = Node::get(&state.db, &node.id).await?.ok_or_else(not_found)?;
    Ok(Json(serde_json::to_value(node).map_err(ApiError::internal)?))
}

async fn update(State(state): State<AppState>, Path(id): Path<String>, JsonBody(input): JsonBody<NodeInput>) -> ApiResult<Json<Value>> {
    let mut node = Node::get(&state.db, &id).await?.ok_or_else(not_found)?;
    input.apply(&mut node)?;
    if node.name.is_empty() {
        return Err(ApiError::bad("name is required"));
    }
    let r = sqlx::query(
        "UPDATE nodes SET name = $2, address = $3, expire_at = $4, panel_url = $5, remark = $6,
            disabled = $7, acme_email = $8, panel_domain = $9, extra_proxies = $10, https_port = $11,
            price_cents = $12, price_currency = $13, price_period_months = $14
         WHERE id = $1",
    )
    .bind(&id)
    .bind(&node.name)
    .bind(&node.address)
    .bind(node.expire_at.map(crate::time::format_secs))
    .bind(&node.panel_url)
    .bind(&node.remark)
    .bind(node.disabled)
    .bind(&node.acme_email)
    .bind(&node.panel_domain)
    .bind(&node.extra_proxies)
    .bind(node.https_port)
    .bind(node.price_cents)
    .bind(&node.price_currency)
    .bind(node.price_period_months)
    .execute(&state.db)
    .await?;
    if r.rows_affected() == 0 {
        return Err(not_found());
    }
    state.nodes_changed();
    let node = Node::get(&state.db, &id).await?.ok_or_else(not_found)?;
    Ok(Json(serde_json::to_value(node).map_err(ApiError::internal)?))
}

/// 删除节点。入站、接入地址、授权、注册令牌等由外键一起删掉，指向它的域名改为未匹配；
/// 账本保留。还有中转指向它时不能删。
async fn remove(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let mut tx = state.db.begin().await?;
    let found: Option<String> = sqlx::query_scalar("SELECT id FROM nodes WHERE id = $1 FOR UPDATE").bind(&id).fetch_optional(&mut *tx).await?;
    if found.is_none() {
        return Err(not_found());
    }
    let all = crate::model::Inbound::list(&mut *tx).await?;
    let relays: Vec<&str> = all.iter().filter(|ib| ib.node_id != id && ib.relay_to() == Some(id.as_str())).map(|ib| ib.tag.as_str()).collect();
    if !relays.is_empty() {
        return Err(ApiError::Conflict(format!("relay inbound(s) on other nodes use this node as landing: {}; change those relays first", relays.join(", "))));
    }
    let ids: Vec<String> = all.iter().filter(|ib| ib.node_id == id).map(|ib| ib.id.clone()).collect();
    super::inbounds::delete_inbounds(&mut tx, &ids).await?;
    sqlx::query("DELETE FROM nodes WHERE id = $1").bind(&id).execute(&mut *tx).await?;
    tx.commit().await?;
    state.nodes_changed();
    Ok(Json(json!({ "deleted": true })))
}

#[derive(Default, Deserialize)]
struct EnrollTokenRequest {
    #[serde(default)]
    ttl_seconds: i64,
}

/// 生成一次性安装令牌和安装命令。节点用它向面板注册（`/v1/node-enroll`）。
async fn enroll_token(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let id = id.trim().to_string();
    if Node::get(&state.db, &id).await?.is_none() {
        return Err(not_found());
    }
    // 请求体可以为空，用默认有效期
    let req: EnrollTokenRequest = if body.iter().all(u8::is_ascii_whitespace) {
        EnrollTokenRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| ApiError::bad("invalid json body"))?
    };
    let ttl = u64::try_from(req.ttl_seconds).ok().filter(|&s| s > 0).map_or(DEFAULT_ENROLL_TTL, Duration::from_secs).min(MAX_ENROLL_TTL);
    let token = random_hex(32);
    let expires_at = Utc::now() + chrono::Duration::from_std(ttl).map_err(ApiError::internal)?;
    sqlx::query("INSERT INTO enroll_tokens (token, node_id, expires_at) VALUES ($1, $2, $3)")
        .bind(&token)
        .bind(&id)
        .bind(expires_at)
        .execute(&state.db)
        .await?;

    let server_url = query.get("server").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| infer_server_url(&headers, &uri));
    let server_url = server_url.trim_end_matches('/').to_string();
    tracing::info!(node_id = %id, ttl_secs = ttl.as_secs(), token_prefix = &token[..8], "签发节点安装令牌");
    Ok(Json(json!({
        "token": token,
        "expires_at": crate::time::format(expires_at),
        "install_command": format!("bash <(curl -fsSL {INSTALL_SCRIPT_URL}) node --server={server_url} --node-id={id} --token={token}"),
        "manual_command": format!("pulse-node enroll --server={server_url} --node-id={id} --token={token}"),
        "server_url": server_url,
    })))
}

/// 按管理员访问面板用的地址推断节点该连的地址（经反向代理时看 X-Forwarded-*）。
fn infer_server_url(headers: &HeaderMap, uri: &Uri) -> String {
    let first = |name: &str| {
        headers.get(name).and_then(|v| v.to_str().ok()).and_then(|v| v.split(',').next()).map(str::trim).filter(|v| !v.is_empty()).map(String::from)
    };
    let scheme = first("x-forwarded-proto").unwrap_or_else(|| "http".into());
    let host = first("x-forwarded-host")
        .or_else(|| headers.get(header::HOST).and_then(|v| v.to_str().ok()).map(String::from))
        .or_else(|| uri.authority().map(|a| a.to_string()))
        .unwrap_or_default();
    if host.is_empty() { String::new() } else { format!("{scheme}://{host}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_url_from_proxy_headers() {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, "127.0.0.1:8080".parse().unwrap());
        let uri: Uri = "/v1/nodes/1/enroll-token".parse().unwrap();
        assert_eq!(infer_server_url(&h, &uri), "http://127.0.0.1:8080");
        h.insert("x-forwarded-proto", "https".parse().unwrap());
        h.insert("x-forwarded-host", "a.example.com, b".parse().unwrap());
        assert_eq!(infer_server_url(&h, &uri), "https://a.example.com");
        assert_eq!(infer_server_url(&HeaderMap::new(), &uri), "");
    }

    #[test]
    fn partial_node_input() {
        let mut n = Node { name: "a".into(), panel_domain: "p.example".into(), https_port: 8443, ..Default::default() };
        let input: NodeInput = serde_json::from_value(json!({"name": " b ", "address": " 1.2.3.4 ", "expire_at": "2027-01-15"})).unwrap();
        input.apply(&mut n).unwrap();
        assert_eq!((n.name.as_str(), n.address.as_str(), n.panel_domain.as_str(), n.https_port), ("b", "1.2.3.4", "p.example", 8443));
        for bad in ["https://1.2.3.4", "1.2.3.4:8081", "a..b", "a b"] {
            assert!(!valid_address(bad), "{bad}");
        }
        for good in ["", "1.2.3.4", "2001:db8::1", "[2001:db8::1]", "cdn-hinet-01.example.com"] {
            assert!(valid_address(good), "{good}");
        }
        assert_eq!(n.expire_at.map(crate::time::format_secs).as_deref(), Some("2027-01-15T00:00:00Z"));
        let clear: NodeInput = serde_json::from_value(json!({"expire_at": null})).unwrap();
        clear.apply(&mut n).unwrap();
        assert_eq!(n.expire_at, None);
        let bad: NodeInput = serde_json::from_value(json!({"https_port": 70000})).unwrap();
        assert!(bad.apply(&mut n).is_err());
    }
}
