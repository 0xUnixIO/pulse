//! 入站和接入地址（hosts）的管理，以及入站的用户分配。只支持 AnyTLS 和 Shadowsocks 2022。
//! AnyTLS 入站可以设为中转（`relay_to` = 落地节点）：中转机不解密，把客户端的 TLS 原样转给落地，
//! 落地解开、认出用户再出站。落地用哪个端口接收由面板自动选（见 `nodecfg::Snapshot::relay_receiver`）。

use std::collections::{BTreeMap, HashSet};

use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use base64::Engine;
use chrono::Utc;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::PgConnection;

use crate::error::{ApiError, ApiResult};
use crate::http::JsonBody;
use crate::model::inbound::{PROTOCOL_ANYTLS, PROTOCOL_NYX, PROTOCOL_SHADOWSOCKS, PROTOCOL_TSUBASA};
use crate::model::{Host, Inbound, UserInbound};
use crate::state::AppState;

/// 节点支持的 Shadowsocks 加密方式（只有 2022 版）。
const SS_METHODS: [&str; 3] = ["2022-blake3-aes-128-gcm", "2022-blake3-aes-256-gcm", "2022-blake3-chacha20-poly1305"];

/// 管理后台接口（要管理员登录）。
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/inbounds", get(list).post(create))
        .route("/v1/inbounds/relay-targets", get(relay_targets))
        .route("/v1/inbounds/{id}", get(show).put(update).delete(remove))
        .route("/v1/inbounds/{id}/hosts", get(inbound_hosts))
        .route("/v1/inbounds/{id}/users", get(inbound_users).put(set_inbound_users))
        .route("/v1/hosts", get(list_hosts).post(create_host))
        .route("/v1/hosts/{id}", get(show_host).put(update_host).delete(remove_host))
}

/// 公开接口（不要管理员登录）。
pub fn public_routes() -> Router<AppState> {
    Router::new()
}

fn inbound_not_found() -> ApiError {
    ApiError::not_found("inbound not found")
}

fn host_not_found() -> ApiError {
    ApiError::not_found("host not found")
}

/// 把请求里出现的字段覆盖到 `base` 上：没出现的字段（以及 null）保持原值，不认识的字段忽略。
/// `relay_to` 例外：显式传 null 表示改回直连。
fn merge_json<T: Serialize + DeserializeOwned>(base: &T, body: &Map<String, Value>) -> ApiResult<T> {
    let mut v = serde_json::to_value(base).map_err(ApiError::internal)?;
    if let Value::Object(m) = &mut v {
        // null 一般当没传；这两个可空字段的 null 表示清除
        for (k, val) in body.iter().filter(|(k, v)| !v.is_null() || matches!(k.as_str(), "relay_to" | "user_speed_mbps" | "user_burst_mb" | "user_burst_mbps"))
        {
            m.insert(k.clone(), val.clone());
        }
    }
    serde_json::from_value(v).map_err(|_| ApiError::bad("invalid json"))
}

// ─── 入站 ───────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct NodeFilter {
    node_id: Option<String>,
}

async fn list(State(state): State<AppState>, Query(q): Query<NodeFilter>) -> ApiResult<Json<Value>> {
    let inbounds = match q.node_id.as_deref().filter(|s| !s.is_empty()) {
        Some(node) => Inbound::select(&state.db, "node_id = $1 ORDER BY port, id", &[node]).await?,
        None => Inbound::list(&state.db).await?,
    };
    let counts: Vec<(String, i64)> =
        sqlx::query_as("SELECT COALESCE(inbound_id, ''), COUNT(DISTINCT user_id)::int8 FROM user_inbounds GROUP BY COALESCE(inbound_id, '')")
            .fetch_all(&state.db)
            .await?;
    let counts: BTreeMap<String, i64> = counts.into_iter().collect();
    Ok(Json(json!({ "inbounds": inbounds, "user_counts": counts })))
}

async fn show(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Inbound>> {
    Ok(Json(Inbound::get(&state.db, &id).await?.ok_or_else(inbound_not_found)?))
}

fn trim_inbound(ib: &mut Inbound) {
    for f in [&mut ib.node_id, &mut ib.protocol, &mut ib.tag, &mut ib.method, &mut ib.password, &mut ib.site] {
        *f = f.trim().to_string();
    }
    ib.relay_to = ib.relay_to.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
}

/// 没填标签时的默认值：SS 用端口，AnyTLS 没有自己的端口，用 id 尾部。
fn default_tag(ib: &Inbound) -> String {
    match ib.protocol.as_str() {
        PROTOCOL_ANYTLS => format!("anytls-{}", &ib.id[ib.id.len().saturating_sub(6)..]),
        PROTOCOL_NYX => format!("nyx-{}", &ib.id[ib.id.len().saturating_sub(6)..]),
        _ => format!("{}-{}", ib.protocol, ib.port),
    }
}

/// 协议相关的检查和补全：SS 要端口、缺省加密方式、没填服务端密钥时生成；AnyTLS 不单独监听端口。
fn check_protocol(ib: &mut Inbound) -> ApiResult<()> {
    match ib.protocol.as_str() {
        PROTOCOL_SHADOWSOCKS => {
            if !(1..=65535).contains(&ib.port) {
                return Err(ApiError::bad("port must be between 1 and 65535"));
            }
            if ib.relay_to.is_some() {
                return Err(ApiError::bad("only anytls inbounds can relay"));
            }
            if ib.method.is_empty() {
                ib.method = SS_METHODS[0].into();
            }
            if !SS_METHODS.contains(&ib.method.as_str()) {
                return Err(ApiError::bad(format!("unsupported shadowsocks method: {} (supported: {})", ib.method, SS_METHODS.join(", "))));
            }
            if ib.password.is_empty() {
                ib.password = crate::domain::groups::new_secret(PROTOCOL_SHADOWSOCKS, &ib.method);
            }
            let want = if ib.method == SS_METHODS[0] { 16 } else { 32 };
            let ok = base64::engine::general_purpose::STANDARD.decode(&ib.password).is_ok_and(|k| k.len() == want);
            if !ok {
                return Err(ApiError::bad(format!("invalid shadowsocks password: must be a base64 key of {want} bytes for {}", ib.method)));
            }
        }
        // AnyTLS / Nyx 用每个用户自己的密码，走节点的 TLS 入口
        PROTOCOL_ANYTLS | PROTOCOL_NYX => {
            ib.method.clear();
            ib.password.clear();
            ib.port = 0;
            ib.forwarders.clear();
        }
        // Tsubasa 独立监听 UDP 端口，需要服务端共享密码
        PROTOCOL_TSUBASA => {
            if !(1..=65535).contains(&ib.port) {
                return Err(ApiError::bad("port must be between 1 and 65535"));
            }
            if ib.relay_to.is_some() {
                return Err(ApiError::bad("only anytls inbounds can relay"));
            }
            if ib.password.is_empty() {
                ib.password = crate::domain::groups::new_secret(PROTOCOL_ANYTLS, "");
            }
            ib.forwarders.clear();
        }
        other => return Err(ApiError::bad(format!("unsupported protocol: {other} (supported: anytls, nyx, shadowsocks, tsubasa)"))),
    }
    Ok(())
}

/// 外部转发出口：IP 或 CIDR，统一写成 CIDR、去重。范围不能太大（IPv4 至少 /16，IPv6 至少 /32），
/// 因为从这些地址来的连接可以自报来源。
fn check_forwarders(ib: &mut Inbound) -> ApiResult<()> {
    let mut out: Vec<String> = Vec::new();
    for raw in &ib.forwarders {
        let s = raw.trim();
        if s.is_empty() {
            continue;
        }
        let net = s
            .parse::<ipnet::IpNet>()
            .or_else(|_| s.parse::<std::net::IpAddr>().map(ipnet::IpNet::from))
            .map_err(|_| ApiError::bad(format!("forwarders: {s} is not an IP address or CIDR")))?
            .trunc();
        let min = if net.addr().is_ipv4() { 16 } else { 32 };
        if net.prefix_len() < min {
            return Err(ApiError::bad(format!("forwarders: {s} is too wide (at least /{min})")));
        }
        let net = net.to_string();
        if !out.contains(&net) {
            out.push(net);
        }
    }
    if out.len() > 64 {
        return Err(ApiError::bad("forwarders: at most 64 entries"));
    }
    ib.forwarders = out;
    Ok(())
}

/// 伪装网站：一个域名，只用于 Tsubasa。
fn check_site(ib: &mut Inbound) -> ApiResult<()> {
    if ib.protocol != PROTOCOL_TSUBASA {
        ib.site.clear();
    }
    ib.site.make_ascii_lowercase();
    let label =
        |l: &str| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let ok =
        ib.site.is_empty() || (ib.site.len() <= 100 && ib.site.contains('.') && ib.site.split('.').all(label) && ib.site.parse::<std::net::IpAddr>().is_err());
    if ok { Ok(()) } else { Err(ApiError::bad("site must be a domain name")) }
}

/// 每用户限速和高速额度的取值范围；高速额度的两个值要么都填，要么都空。
fn check_user_limits(ib: &Inbound) -> ApiResult<()> {
    if ib.user_speed_mbps.is_some_and(|v| !(1..=100_000).contains(&v)) {
        return Err(ApiError::bad("user_speed_mbps must be between 1 and 100000, or null for no limit"));
    }
    match (ib.user_burst_mb, ib.user_burst_mbps) {
        (None, None) => {}
        (Some(mb), Some(mbps)) => {
            if !(1..=100_000_000).contains(&mb) {
                return Err(ApiError::bad("user_burst_mb must be between 1 and 100000000"));
            }
            if !(1..=100_000).contains(&mbps) {
                return Err(ApiError::bad("user_burst_mbps must be between 1 and 100000"));
            }
        }
        _ => return Err(ApiError::bad("user_burst_mb and user_burst_mbps must be set together, or both null")),
    }
    Ok(())
}

async fn check_relay(db: &sqlx::PgPool, ib: &Inbound) -> ApiResult<()> {
    let Some(target) = ib.relay_to() else {
        return Ok(());
    };
    if target == ib.node_id {
        return Err(ApiError::bad("an inbound cannot relay to its own node"));
    }
    if crate::model::Node::get(db, target).await?.is_none() {
        return Err(ApiError::bad("relay target node not found"));
    }
    let receiver: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM inbounds WHERE node_id = $1 AND protocol = $2 AND port > 0)")
        .bind(target)
        .bind(PROTOCOL_SHADOWSOCKS)
        .fetch_one(db)
        .await?;
    if !receiver {
        return Err(ApiError::bad("the landing node has no shadowsocks inbound to receive relayed connections"));
    }
    Ok(())
}

/// 写入入站。锁住节点行，同一节点上的改动串行，端口和标签的检查才可靠。
async fn save_inbound(state: &AppState, ib: &Inbound, old: Option<&Inbound>) -> ApiResult<()> {
    let mut tx = state.db.begin().await?;
    let node: Option<String> = sqlx::query_scalar("SELECT id FROM nodes WHERE id = $1 FOR UPDATE").bind(&ib.node_id).fetch_optional(&mut *tx).await?;
    let moved = old.is_none_or(|o| o.node_id != ib.node_id);
    if moved && node.is_none() {
        return Err(ApiError::bad("node not found"));
    }
    let clash: Option<String> = sqlx::query_scalar("SELECT COALESCE(tag, '') FROM inbounds WHERE node_id = $1 AND port = $2 AND port > 0 AND id <> $3 LIMIT 1")
        .bind(&ib.node_id)
        .bind(i64::from(ib.port))
        .bind(&ib.id)
        .fetch_optional(&mut *tx)
        .await?;
    if let Some(tag) = clash {
        return Err(ApiError::Conflict(format!("port {} is already used by inbound {tag} on this node", ib.port)));
    }
    // 用量按“用户名@标签”上报，同一节点上标签必须唯一
    let tag_taken: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM inbounds WHERE node_id = $1 AND tag = $2 AND id <> $3)")
        .bind(&ib.node_id)
        .bind(&ib.tag)
        .bind(&ib.id)
        .fetch_one(&mut *tx)
        .await?;
    if tag_taken {
        return Err(ApiError::Conflict(format!("tag {} is already used on this node", ib.tag)));
    }
    sqlx::query(
        "INSERT INTO inbounds (id, node_id, protocol, tag, port, method, password, relay_to, traffic_rate, user_speed_mbps,
                               user_burst_mb, user_burst_mbps, forwarders, site)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
         ON CONFLICT (id) DO UPDATE SET node_id = excluded.node_id, protocol = excluded.protocol, tag = excluded.tag,
            port = excluded.port, method = excluded.method, password = excluded.password,
            relay_to = excluded.relay_to, traffic_rate = excluded.traffic_rate, user_speed_mbps = excluded.user_speed_mbps,
            user_burst_mb = excluded.user_burst_mb, user_burst_mbps = excluded.user_burst_mbps, forwarders = excluded.forwarders,
            site = excluded.site",
    )
    .bind(&ib.id)
    .bind(&ib.node_id)
    .bind(&ib.protocol)
    .bind(&ib.tag)
    .bind(i64::from(ib.port))
    .bind(&ib.method)
    .bind(&ib.password)
    .bind(&ib.relay_to)
    .bind(ib.traffic_rate)
    .bind(ib.user_speed_mbps)
    .bind(ib.user_burst_mb)
    .bind(ib.user_burst_mbps)
    .bind(&ib.forwarders)
    .bind(&ib.site)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// 计费倍率：大于 0、不超过 100。不给时新建取 1、修改保持原值。
fn check_rate(ib: &Inbound) -> ApiResult<()> {
    if ib.traffic_rate.is_finite() && ib.traffic_rate > 0.0 && ib.traffic_rate <= 100.0 { Ok(()) } else { Err(ApiError::bad("invalid traffic_rate")) }
}

async fn create(State(state): State<AppState>, JsonBody(body): JsonBody<Map<String, Value>>) -> ApiResult<Json<Inbound>> {
    let mut ib: Inbound = merge_json(&Inbound { traffic_rate: 1.0, ..Default::default() }, &body)?;
    ib.id = crate::ids::next_string();
    trim_inbound(&mut ib);
    if ib.node_id.is_empty() || ib.protocol.is_empty() {
        return Err(ApiError::bad("node_id and protocol are required"));
    }
    check_rate(&ib)?;
    check_protocol(&mut ib)?;
    if ib.tag.is_empty() {
        ib.tag = default_tag(&ib);
    }
    check_user_limits(&ib)?;
    check_forwarders(&mut ib)?;
    check_site(&mut ib)?;
    check_relay(&state.db, &ib).await?;
    save_inbound(&state, &ib, None).await?;
    state.nodes_changed();
    Ok(Json(ib))
}

/// 部分更新：请求里没有的字段保持原值。
async fn update(State(state): State<AppState>, Path(id): Path<String>, JsonBody(body): JsonBody<Map<String, Value>>) -> ApiResult<Json<Inbound>> {
    let old = Inbound::get(&state.db, &id).await?.ok_or_else(inbound_not_found)?;
    let mut ib = merge_json(&old, &body)?;
    ib.id = id;
    trim_inbound(&mut ib);
    if ib.node_id.is_empty() || ib.protocol.is_empty() {
        return Err(ApiError::bad("node_id and protocol are required"));
    }
    check_rate(&ib)?;
    check_protocol(&mut ib)?;
    if ib.tag.is_empty() {
        ib.tag = default_tag(&ib);
    }
    check_user_limits(&ib)?;
    check_forwarders(&mut ib)?;
    check_site(&mut ib)?;
    check_relay(&state.db, &ib).await?;
    if old.protocol == PROTOCOL_SHADOWSOCKS && (ib.protocol != PROTOCOL_SHADOWSOCKS || ib.node_id != old.node_id) {
        // 这个入站原来可能是所在节点接收中转的唯一端口
        ensure_relay_receivers(&Inbound::list(&state.db).await?, std::slice::from_ref(&old.id))?;
    }
    save_inbound(&state, &ib, Some(&old)).await?;
    state.nodes_changed();
    Ok(Json(ib))
}

/// 去掉这些入站后，它们所在的节点如果还被中转指向，上面得还有一个 Shadowsocks 入站来接收中转，
/// 否则那些中转会悄悄失效。
pub(crate) fn ensure_relay_receivers(all: &[Inbound], removing: &[String]) -> ApiResult<()> {
    let receiver = |i: &Inbound| i.protocol == PROTOCOL_SHADOWSOCKS && i.port > 0;
    let losing: Vec<&str> = all.iter().filter(|i| removing.contains(&i.id) && receiver(i)).map(|i| i.node_id.as_str()).collect();
    let kept = |i: &&Inbound| !removing.contains(&i.id);
    let broken: Vec<&str> = all
        .iter()
        .filter(kept)
        .filter(|r| r.relay_to().is_some_and(|landing| losing.contains(&landing) && !all.iter().filter(kept).any(|i| i.node_id == landing && receiver(i))))
        .map(|r| r.tag.as_str())
        .collect();
    if broken.is_empty() {
        return Ok(());
    }
    Err(ApiError::Conflict(format!(
        "the landing node would have no shadowsocks inbound to receive relays from: {}; change those relays first",
        broken.join(", ")
    )))
}

/// 删除入站，并从用户组的入站列表里去掉。接入地址、用户授权、排除记录由外键一起删掉。
pub(crate) async fn delete_inbounds(tx: &mut PgConnection, ids: &[String]) -> sqlx::Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    sqlx::query("DELETE FROM inbounds WHERE id = ANY($1)").bind(ids).execute(&mut *tx).await?;
    sqlx::query(
        "UPDATE user_groups g SET inbound_ids = COALESCE((
             SELECT string_agg(btrim(x), ',' ORDER BY n) FROM unnest(string_to_array(g.inbound_ids, ',')) WITH ORDINALITY AS t(x, n)
             WHERE btrim(x) <> '' AND NOT (btrim(x) = ANY($1))), '')
         WHERE EXISTS (SELECT 1 FROM unnest(string_to_array(g.inbound_ids, ',')) AS x WHERE btrim(x) = ANY($1))",
    )
    .bind(ids)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

async fn remove(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let mut tx = state.db.begin().await?;
    let all = Inbound::list(&mut *tx).await?;
    if !all.iter().any(|ib| ib.id == id) {
        return Err(inbound_not_found());
    }
    let ids = [id];
    ensure_relay_receivers(&all, &ids)?;
    delete_inbounds(&mut tx, &ids).await?;
    tx.commit().await?;
    state.nodes_changed();
    Ok(Json(json!({ "deleted": true })))
}

async fn inbound_hosts(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if Inbound::get(&state.db, &id).await?.is_none() {
        return Err(inbound_not_found());
    }
    let hosts = Host::select(&state.db, "inbound_id = $1 ORDER BY id", &[&id]).await?;
    Ok(Json(json!({ "hosts": hosts })))
}

/// 中转可选的落地节点：启用、且有 Shadowsocks 入站能接收中转的节点。
async fn relay_targets(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT n.id, COALESCE(n.name, '') FROM nodes n
         WHERE NOT n.disabled AND EXISTS (SELECT 1 FROM inbounds i WHERE i.node_id = n.id AND i.protocol = $1 AND i.port > 0)
         ORDER BY n.name, n.id",
    )
    .bind(PROTOCOL_SHADOWSOCKS)
    .fetch_all(&state.db)
    .await?;
    let nodes: Vec<Value> = rows.into_iter().map(|(id, name)| json!({ "id": id, "name": name })).collect();
    Ok(Json(json!({ "nodes": nodes })))
}

// ─── 入站的用户分配 ─────────────────────────────────────────────────────

async fn inbound_users(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if Inbound::get(&state.db, &id).await?.is_none() {
        return Err(inbound_not_found());
    }
    // user_ids：单独授权的用户（可在这里增删）；group_user_ids：通过用户组获得这条线路的用户（在用户组里管）
    let rows: Vec<(String, bool)> = sqlx::query_as(
        "SELECT user_id, group_id <> '' AS via_group FROM user_inbounds WHERE inbound_id = $1 AND COALESCE(user_id, '') <> ''
         GROUP BY user_id, group_id <> '' ORDER BY MIN(id)",
    )
    .bind(&id)
    .fetch_all(&state.db)
    .await?;
    let pick = |g: bool| rows.iter().filter(|r| r.1 == g).map(|r| r.0.clone()).collect::<Vec<_>>();
    Ok(Json(json!({ "user_ids": pick(false), "group_user_ids": pick(true) })))
}

#[derive(Deserialize)]
struct UsersBody {
    #[serde(default)]
    user_ids: Option<Vec<String>>,
}

/// 按勾选结果增删单独授权。来自用户组的授权不动（在用户组里管）。
async fn set_inbound_users(State(state): State<AppState>, Path(id): Path<String>, JsonBody(body): JsonBody<UsersBody>) -> ApiResult<Json<Value>> {
    let mut wanted: Vec<String> = Vec::new();
    for uid in body.user_ids.unwrap_or_default() {
        let uid = uid.trim().to_string();
        if !uid.is_empty() && !wanted.contains(&uid) {
            wanted.push(uid);
        }
    }
    let mut tx = state.db.begin().await?;
    let ib = Inbound::get(&mut *tx, &id).await?.ok_or_else(inbound_not_found)?;
    let existing = UserInbound::select(&mut *tx, "inbound_id = $1 AND group_id = '' ORDER BY id", &[&id]).await?;
    let dropped: Vec<&UserInbound> = existing.iter().filter(|a| !wanted.contains(&a.user_id)).collect();
    if !dropped.is_empty() {
        let ids: Vec<String> = dropped.iter().map(|a| a.id.clone()).collect();
        sqlx::query("DELETE FROM user_inbounds WHERE id = ANY($1)").bind(&ids).execute(&mut *tx).await?;
    }
    let have: HashSet<&str> = existing.iter().map(|a| a.user_id.as_str()).collect();
    for uid in wanted.iter().filter(|u| !have.contains(u.as_str())) {
        // 不存在的用户跳过
        sqlx::query(
            "INSERT INTO user_inbounds (id, user_id, inbound_id, created_at, group_id)
             SELECT $1, $2, $3, $4, '' WHERE EXISTS (SELECT 1 FROM users WHERE id = $2)",
        )
        .bind(crate::ids::next_string())
        .bind(uid)
        .bind(&ib.id)
        .bind(crate::time::format(Utc::now()))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    state.nodes_changed();
    Ok(Json(json!({ "ok": true })))
}

// ─── 接入地址 ───────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct InboundFilter {
    inbound_id: Option<String>,
}

async fn list_hosts(State(state): State<AppState>, Query(q): Query<InboundFilter>) -> ApiResult<Json<Value>> {
    let hosts = match q.inbound_id.as_deref().filter(|s| !s.is_empty()) {
        Some(ib) => Host::select(&state.db, "inbound_id = $1 ORDER BY id", &[ib]).await?,
        None => Host::list(&state.db).await?,
    };
    Ok(Json(json!({ "hosts": hosts })))
}

async fn get_host(db: &sqlx::PgPool, id: &str) -> ApiResult<Host> {
    Host::select(db, "id = $1", &[id]).await?.into_iter().next().ok_or_else(host_not_found)
}

async fn show_host(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Host>> {
    Ok(Json(get_host(&state.db, &id).await?))
}

/// 去掉首尾空白、补默认值、检查引用。
async fn check_host(db: &sqlx::PgPool, h: &mut Host) -> ApiResult<()> {
    for f in [&mut h.inbound_id, &mut h.address, &mut h.remark, &mut h.sni, &mut h.country, &mut h.region, &mut h.network, &mut h.entry, &mut h.tags] {
        *f = f.trim().to_string();
    }
    if h.inbound_id.is_empty() || h.address.is_empty() {
        return Err(ApiError::bad("inbound_id and address are required"));
    }
    if !(1..=65535).contains(&h.port) {
        return Err(ApiError::bad("port must be between 1 and 65535"));
    }
    if Inbound::get(db, &h.inbound_id).await?.is_none() {
        return Err(inbound_not_found());
    }
    Ok(())
}

async fn save_host(db: &sqlx::PgPool, h: &Host) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO hosts (id, inbound_id, remark, address, port, sni, allow_insecure, country, region, network, entry, tags)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
         ON CONFLICT (id) DO UPDATE SET inbound_id = excluded.inbound_id, remark = excluded.remark, address = excluded.address,
            port = excluded.port, sni = excluded.sni, allow_insecure = excluded.allow_insecure, country = excluded.country,
            region = excluded.region, network = excluded.network, entry = excluded.entry, tags = excluded.tags",
    )
    .bind(&h.id)
    .bind(&h.inbound_id)
    .bind(&h.remark)
    .bind(&h.address)
    .bind(i64::from(h.port))
    .bind(&h.sni)
    .bind(h.allow_insecure)
    .bind(&h.country)
    .bind(&h.region)
    .bind(&h.network)
    .bind(&h.entry)
    .bind(&h.tags)
    .execute(db)
    .await?;
    Ok(())
}

async fn create_host(State(state): State<AppState>, JsonBody(body): JsonBody<Map<String, Value>>) -> ApiResult<Json<Host>> {
    let mut h: Host = merge_json(&Host::default(), &body)?;
    h.id = crate::ids::next_string();
    check_host(&state.db, &mut h).await?;
    save_host(&state.db, &h).await?;
    state.nodes_changed();
    Ok(Json(h))
}

/// 部分更新：请求里没有的字段保持原值（前端只提交表单里的字段）。
async fn update_host(State(state): State<AppState>, Path(id): Path<String>, JsonBody(body): JsonBody<Map<String, Value>>) -> ApiResult<Json<Host>> {
    let old = get_host(&state.db, &id).await?;
    let mut h = merge_json(&old, &body)?;
    h.id = id;
    check_host(&state.db, &mut h).await?;
    save_host(&state.db, &h).await?;
    state.nodes_changed();
    Ok(Json(h))
}

async fn remove_host(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let r = sqlx::query("DELETE FROM hosts WHERE id = $1").bind(&id).execute(&state.db).await?;
    if r.rows_affected() == 0 {
        return Err(host_not_found());
    }
    state.nodes_changed();
    Ok(Json(json!({ "deleted": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_keeps_absent_fields_and_ignores_unknown() {
        let base = Host { id: "h1".into(), inbound_id: "i1".into(), remark: "keep".into(), address: "a".into(), port: 443, ..Default::default() };
        let body = json!({"address": "b", "reality_short_id": "x", "port": null}).as_object().cloned().unwrap();
        let h: Host = merge_json(&base, &body).unwrap();
        assert_eq!((h.remark.as_str(), h.address.as_str(), h.port), ("keep", "b", 443));
        let bad = json!({"port": "443"}).as_object().cloned().unwrap();
        assert!(merge_json(&base, &bad).is_err());
    }

    #[test]
    fn shadowsocks_defaults_and_checks() {
        let mut ib = Inbound { protocol: "shadowsocks".into(), port: 8388, ..Default::default() };
        check_protocol(&mut ib).unwrap();
        assert_eq!(ib.method, "2022-blake3-aes-128-gcm");
        assert_eq!(base64::engine::general_purpose::STANDARD.decode(&ib.password).unwrap().len(), 16);
        ib.method = "2022-blake3-aes-256-gcm".into();
        assert!(check_protocol(&mut ib).is_err(), "16 字节的密钥不能用于 256 位");
        ib.method = "aes-128-gcm".into();
        assert!(check_protocol(&mut ib).is_err());
        let mut vless = Inbound { protocol: "vless".into(), port: 443, ..Default::default() };
        assert!(check_protocol(&mut vless).is_err());
        let mut at = Inbound { protocol: "anytls".into(), port: 443, method: "x".into(), ..Default::default() };
        check_protocol(&mut at).unwrap();
        assert_eq!((at.port, at.method.as_str()), (0, ""), "AnyTLS 不单独监听端口");
        let mut ss_relay = Inbound { protocol: "shadowsocks".into(), port: 8388, relay_to: Some("n2".into()), ..Default::default() };
        assert!(check_protocol(&mut ss_relay).is_err(), "只有 AnyTLS 能做中转");
    }
}
