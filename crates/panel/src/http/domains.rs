//! 域名：Cloudflare 上托管的域名（cf_domains）和它们的 DNS 记录，节点域名表（node_domains，
//! 入站选域名时用），以及节点申请证书用的全局 Cloudflare 令牌。

use std::collections::{BTreeMap, HashMap};

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::cloudflare::{self, DnsRecord};
use crate::error::ApiError;
use crate::http::JsonBody;
use crate::model::{Node, settings};
use crate::state::AppState;

/// settings 表里全局 Cloudflare 令牌的键。
const CF_TOKEN_KEY: &str = "cf_token";

/// 管理后台接口（要管理员登录）。
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/cf-domains", get(list_cf_domains).post(create_cf_domain))
        .route("/v1/cf-domains/verify-token", post(verify_token))
        .route("/v1/cf-domains/{id}", axum::routing::delete(delete_cf_domain))
        .route("/v1/cf-domains/{id}/records", get(list_records).post(create_record))
        .route("/v1/cf-domains/{id}/records/{record_id}", put(update_record).delete(delete_record))
        .route("/v1/node-domains", get(list_node_domains))
        .route("/v1/node-domains/sync", post(sync_node_domains))
        .route("/v1/node-domains/{id}", get(show_node_domain).put(update_node_domain).delete(delete_node_domain))
        .route("/v1/settings/cf-token", get(get_cf_token).put(put_cf_token))
}

/// 公开接口（不要管理员登录）。
pub fn public_routes() -> Router<AppState> {
    Router::new()
}

/// 本模块的错误：除了通用错误，Cloudflare 调用失败时与 Go 一样回 500 并带上原因，管理员能看到哪里不对。
enum Error {
    Api(ApiError),
    Upstream(StatusCode, String),
}

type Result<T> = std::result::Result<T, Error>;

impl From<ApiError> for Error {
    fn from(e: ApiError) -> Self {
        Self::Api(e)
    }
}

impl From<sqlx::Error> for Error {
    fn from(e: sqlx::Error) -> Self {
        Self::Api(e.into())
    }
}

impl From<cloudflare::Error> for Error {
    fn from(e: cloudflare::Error) -> Self {
        Self::Upstream(StatusCode::INTERNAL_SERVER_ERROR, e.0)
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        match self {
            Self::Api(e) => e.into_response(),
            Self::Upstream(status, msg) => {
                tracing::warn!("Cloudflare 调用失败: {msg}");
                (status, Json(json!({ "error": msg }))).into_response()
            }
        }
    }
}

/// 只留前后各 4 位，与 Go 相同。
fn mask_token(token: &str) -> String {
    let chars: Vec<char> = token.chars().collect();
    if chars.len() <= 8 {
        return "****".into();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}****{tail}")
}

// ─── Cloudflare 域名 ────────────────────────────────────────────────────

#[derive(Serialize, sqlx::FromRow)]
struct CfDomain {
    id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    cf_token: String,
    zone_id: String,
    zone_name: String,
    remark: String,
}

impl CfDomain {
    fn masked(mut self) -> Self {
        self.cf_token = mask_token(&self.cf_token);
        self
    }

    /// 调 Cloudflare 前确认 zone id 可以安全地拼进路径。
    fn client(&self) -> Result<cloudflare::Client> {
        if !cloudflare::valid_id(&self.zone_id) {
            return Err(ApiError::bad("invalid zone_id").into());
        }
        Ok(cloudflare::Client::new(&self.cf_token))
    }
}

const CF_DOMAIN_COLUMNS: &str =
    "id, COALESCE(cf_token, '') AS cf_token, COALESCE(zone_id, '') AS zone_id, COALESCE(zone_name, '') AS zone_name, COALESCE(remark, '') AS remark";

async fn get_cf_domain(db: &sqlx::PgPool, id: &str) -> Result<CfDomain> {
    let sql = format!("SELECT {CF_DOMAIN_COLUMNS} FROM cf_domains WHERE id = $1");
    sqlx::query_as::<_, CfDomain>(sqlx::AssertSqlSafe(sql)).bind(id).fetch_optional(db).await?.ok_or_else(|| ApiError::not_found("cf domain not found").into())
}

async fn list_cf_domains(State(state): State<AppState>) -> Result<Json<Value>> {
    let sql = format!("SELECT {CF_DOMAIN_COLUMNS} FROM cf_domains ORDER BY id");
    let domains: Vec<CfDomain> = sqlx::query_as(sqlx::AssertSqlSafe(sql)).fetch_all(&state.db).await?;
    let domains: Vec<CfDomain> = domains.into_iter().map(CfDomain::masked).collect();
    Ok(Json(json!({ "domains": domains })))
}

#[derive(Deserialize)]
struct CreateCfDomain {
    #[serde(default)]
    cf_token: String,
    #[serde(default)]
    zone_id: String,
    #[serde(default)]
    zone_name: String,
    #[serde(default)]
    remark: String,
}

/// 添加域名。同一个 zone 再添加时更新令牌和备注，不重复建记录（换令牌就是再添加一次）。
async fn create_cf_domain(State(state): State<AppState>, JsonBody(req): JsonBody<CreateCfDomain>) -> Result<(StatusCode, Json<CfDomain>)> {
    let (token, zone_id, zone_name) = (req.cf_token.trim(), req.zone_id.trim(), req.zone_name.trim());
    if token.is_empty() || zone_id.is_empty() || zone_name.is_empty() {
        return Err(ApiError::bad("cf_token, zone_id and zone_name are required").into());
    }
    if !cloudflare::valid_id(zone_id) {
        return Err(ApiError::bad("invalid zone_id").into());
    }
    let mut tx = state.db.begin().await?;
    let existing: Option<String> =
        sqlx::query_scalar("SELECT id FROM cf_domains WHERE zone_id = $1 ORDER BY id LIMIT 1 FOR UPDATE").bind(zone_id).fetch_optional(&mut *tx).await?;
    let id = existing.unwrap_or_else(crate::ids::next_string);
    sqlx::query(
        "INSERT INTO cf_domains (id, cf_token, zone_id, zone_name, remark) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (id) DO UPDATE SET cf_token = excluded.cf_token, zone_id = excluded.zone_id,
            zone_name = excluded.zone_name, remark = excluded.remark",
    )
    .bind(&id)
    .bind(token)
    .bind(zone_id)
    .bind(zone_name)
    .bind(req.remark.trim())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let domain = CfDomain { id, cf_token: token.into(), zone_id: zone_id.into(), zone_name: zone_name.into(), remark: req.remark.trim().into() };
    Ok((StatusCode::CREATED, Json(domain.masked())))
}

/// 删除域名，连带它同步来的节点域名（之后无法再从 Cloudflare 同步或在页面上管理）。
async fn delete_cf_domain(State(state): State<AppState>, Path(id): Path<String>) -> Result<Json<Value>> {
    let mut tx = state.db.begin().await?;
    let r = sqlx::query("DELETE FROM cf_domains WHERE id = $1").bind(&id).execute(&mut *tx).await?;
    if r.rows_affected() == 0 {
        return Err(ApiError::not_found("cf domain not found").into());
    }
    sqlx::query("DELETE FROM node_domains WHERE cf_domain_id = $1").bind(&id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({ "deleted": true })))
}

#[derive(Deserialize)]
struct VerifyTokenRequest {
    #[serde(default)]
    cf_token: String,
}

/// 检查令牌并列出它能管理的域名。账号级令牌过不了 /user/tokens/verify，但能列出域名就算可用。
async fn verify_token(JsonBody(req): JsonBody<VerifyTokenRequest>) -> Result<Json<Value>> {
    let token = req.cf_token.trim();
    if token.is_empty() {
        return Err(ApiError::bad("cf_token is required").into());
    }
    let client = cloudflare::Client::new(token);
    let verified = client.verify_token().await;
    match client.list_zones().await {
        Ok(zones) => Ok(Json(json!({ "zones": zones }))),
        Err(e) => match verified {
            Err(v) => Err(ApiError::bad(format!("token verification failed: {v}")).into()),
            Ok(()) => Err(Error::Upstream(StatusCode::INTERNAL_SERVER_ERROR, format!("failed to list zones: {e}"))),
        },
    }
}

// ─── DNS 记录 ───────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct RecordQuery {
    #[serde(rename = "type")]
    kind: Option<String>,
}

async fn list_records(State(state): State<AppState>, Path(id): Path<String>, Query(q): Query<RecordQuery>) -> Result<Json<Value>> {
    let domain = get_cf_domain(&state.db, &id).await?;
    let records = domain.client()?.list_dns_records(&domain.zone_id, q.kind.as_deref().unwrap_or("").trim(), "").await?;
    Ok(Json(json!({ "records": records })))
}

fn check_record(rec: &mut DnsRecord) -> Result<()> {
    rec.kind = rec.kind.trim().to_uppercase();
    rec.name = rec.name.trim().to_string();
    rec.content = rec.content.trim().to_string();
    if rec.kind.is_empty() || rec.name.is_empty() || rec.content.is_empty() {
        return Err(ApiError::bad("type, name and content are required").into());
    }
    if rec.ttl <= 0 {
        rec.ttl = 1;
    }
    rec.id.clear();
    Ok(())
}

fn check_record_id(record_id: &str) -> Result<()> {
    if cloudflare::valid_id(record_id) { Ok(()) } else { Err(ApiError::bad("invalid record id").into()) }
}

async fn create_record(State(state): State<AppState>, Path(id): Path<String>, JsonBody(mut rec): JsonBody<DnsRecord>) -> Result<(StatusCode, Json<DnsRecord>)> {
    let domain = get_cf_domain(&state.db, &id).await?;
    check_record(&mut rec)?;
    let created = domain.client()?.create_dns_record(&domain.zone_id, &rec).await?;
    mirror_node_domain(&state, &id, &created).await;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn update_record(
    State(state): State<AppState>,
    Path((id, record_id)): Path<(String, String)>,
    JsonBody(mut rec): JsonBody<DnsRecord>,
) -> Result<Json<DnsRecord>> {
    check_record_id(&record_id)?;
    let domain = get_cf_domain(&state.db, &id).await?;
    check_record(&mut rec)?;
    let client = domain.client()?;
    // 改了名字时旧名字的节点域名要跟着处理
    let before = client.get_dns_record(&domain.zone_id, &record_id).await.ok();
    let updated = client.update_dns_record(&domain.zone_id, &record_id, &rec).await?;
    mirror_node_domain(&state, &id, &updated).await;
    if let Some(old) = before.filter(|b| b.name != updated.name) {
        forget_node_domain(&state, &client, &domain, &old).await;
    }
    Ok(Json(updated))
}

async fn delete_record(State(state): State<AppState>, Path((id, record_id)): Path<(String, String)>) -> Result<Json<Value>> {
    check_record_id(&record_id)?;
    let domain = get_cf_domain(&state.db, &id).await?;
    let client = domain.client()?;
    let before = client.get_dns_record(&domain.zone_id, &record_id).await.ok();
    client.delete_dns_record(&domain.zone_id, &record_id).await?;
    if let Some(old) = before {
        forget_node_domain(&state, &client, &domain, &old).await;
    }
    Ok(Json(json!({ "deleted": true })))
}

// ─── 节点域名 ───────────────────────────────────────────────────────────

#[derive(Serialize, sqlx::FromRow)]
struct NodeDomain {
    id: String,
    node_id: String,
    cf_domain_id: String,
    fqdn: String,
    record_type: String,
    content: String,
    proxied: bool,
    #[serde(with = "crate::time::go")]
    synced_at: DateTime<Utc>,
}

const ND_COLUMNS: &str = "id, COALESCE(node_id, '') AS node_id, cf_domain_id, fqdn, record_type, content, proxied, synced_at";

fn is_node_record(kind: &str) -> bool {
    matches!(kind, "A" | "AAAA" | "CNAME")
}

/// 公网地址 → 节点 id，按 IP 自动把记录分给节点。
async fn node_ip_map(db: &sqlx::PgPool) -> sqlx::Result<HashMap<String, String>> {
    Ok(Node::list(db).await?.into_iter().filter_map(|n| n.public_host().map(|h| (h, n.id))).collect())
}

async fn upsert_node_domain(db: impl sqlx::PgExecutor<'_>, cf_domain_id: &str, rec: &DnsRecord, node_id: &str) -> sqlx::Result<NodeDomain> {
    let sql = format!(
        "INSERT INTO node_domains (id, node_id, cf_domain_id, fqdn, record_type, content, proxied, synced_at)
         VALUES ($1, NULLIF($2, ''), $3, $4, $5, $6, $7, NOW())
         ON CONFLICT (fqdn) DO UPDATE SET node_id = excluded.node_id, cf_domain_id = excluded.cf_domain_id,
            record_type = excluded.record_type, content = excluded.content, proxied = excluded.proxied, synced_at = NOW()
         RETURNING {ND_COLUMNS}"
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(crate::ids::next_string())
        .bind(node_id)
        .bind(cf_domain_id)
        .bind(&rec.name)
        .bind(&rec.kind)
        .bind(&rec.content)
        .bind(rec.proxied)
        .fetch_one(db)
        .await
}

/// 记录该分给哪个节点：A/AAAA 按 IP 匹配；匹配不到时保留原来的分配（管理员可能手动指定过）。
fn pick_node(rec: &DnsRecord, ips: &HashMap<String, String>, assigned: &HashMap<String, String>) -> String {
    let by_ip = if rec.kind == "A" || rec.kind == "AAAA" { ips.get(&rec.content) } else { None };
    by_ip.or_else(|| assigned.get(&rec.name)).cloned().unwrap_or_default()
}

async fn assigned_nodes(db: &sqlx::PgPool) -> sqlx::Result<HashMap<String, String>> {
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT fqdn, COALESCE(node_id, '') FROM node_domains").fetch_all(db).await?;
    Ok(rows.into_iter().collect())
}

/// 面板里新建或修改的记录同步写进节点域名表，入站选域名时不用先“从 CF 同步”。
/// 失败只记日志，不影响 Cloudflare 上已经成功的操作。
async fn mirror_node_domain(state: &AppState, cf_domain_id: &str, rec: &DnsRecord) {
    if rec.name.is_empty() || !is_node_record(&rec.kind) {
        return;
    }
    let result = async {
        let node = pick_node(rec, &node_ip_map(&state.db).await?, &assigned_nodes(&state.db).await?);
        upsert_node_domain(&state.db, cf_domain_id, rec, &node).await
    }
    .await;
    if let Err(e) = result {
        tracing::warn!(fqdn = %rec.name, "DNS 记录改动后同步节点域名失败: {e}");
    }
}

/// 记录删掉（或改名）后，这个名字下没有别的 A/AAAA/CNAME 记录了，就从节点域名表里去掉。
async fn forget_node_domain(state: &AppState, client: &cloudflare::Client, domain: &CfDomain, old: &DnsRecord) {
    if old.name.is_empty() || !is_node_record(&old.kind) {
        return;
    }
    let remaining = match client.list_dns_records(&domain.zone_id, "", &old.name).await {
        Ok(r) => r.into_iter().filter(|r| r.name == old.name && is_node_record(&r.kind)).collect::<Vec<_>>(),
        Err(e) => {
            tracing::warn!(fqdn = %old.name, "查询剩余 DNS 记录失败: {e}");
            return;
        }
    };
    let result = match remaining.first() {
        Some(rec) => {
            mirror_node_domain(state, &domain.id, rec).await;
            Ok(())
        }
        None => {
            sqlx::query("DELETE FROM node_domains WHERE fqdn = $1 AND cf_domain_id = $2").bind(&old.name).bind(&domain.id).execute(&state.db).await.map(|_| ())
        }
    };
    if let Err(e) = result {
        tracing::warn!(fqdn = %old.name, "清理节点域名失败: {e}");
    }
}

#[derive(Deserialize)]
struct NodeDomainQuery {
    cf_domain_id: Option<String>,
}

async fn list_node_domains(State(state): State<AppState>, Query(q): Query<NodeDomainQuery>) -> Result<Json<Value>> {
    let list: Vec<NodeDomain> = match q.cf_domain_id.as_deref().filter(|s| !s.is_empty()) {
        Some(cf) => {
            let sql = format!("SELECT {ND_COLUMNS} FROM node_domains WHERE cf_domain_id = $1 ORDER BY fqdn");
            sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(cf).fetch_all(&state.db).await?
        }
        None => {
            let sql = format!("SELECT {ND_COLUMNS} FROM node_domains ORDER BY fqdn");
            sqlx::query_as(sqlx::AssertSqlSafe(sql)).fetch_all(&state.db).await?
        }
    };
    Ok(Json(json!({ "node_domains": list })))
}

fn nd_not_found() -> Error {
    ApiError::not_found("not found").into()
}

async fn show_node_domain(State(state): State<AppState>, Path(id): Path<String>) -> Result<Json<NodeDomain>> {
    let sql = format!("SELECT {ND_COLUMNS} FROM node_domains WHERE id = $1");
    let nd: Option<NodeDomain> = sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(&id).fetch_optional(&state.db).await?;
    nd.map(Json).ok_or_else(nd_not_found)
}

#[derive(Deserialize)]
struct AssignNode {
    #[serde(default)]
    node_id: String,
}

async fn ensure_node(db: &sqlx::PgPool, node_id: &str) -> Result<()> {
    if !node_id.is_empty() && Node::get(db, node_id).await?.is_none() {
        return Err(ApiError::bad("node not found").into());
    }
    Ok(())
}

/// 改节点分配（空表示不分配）。
async fn update_node_domain(State(state): State<AppState>, Path(id): Path<String>, JsonBody(body): JsonBody<AssignNode>) -> Result<Json<NodeDomain>> {
    let node_id = body.node_id.trim();
    ensure_node(&state.db, node_id).await?;
    let sql = format!("UPDATE node_domains SET node_id = NULLIF($2, '') WHERE id = $1 RETURNING {ND_COLUMNS}");
    let nd: Option<NodeDomain> = sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(&id).bind(node_id).fetch_optional(&state.db).await?;
    nd.map(Json).ok_or_else(nd_not_found)
}

async fn delete_node_domain(State(state): State<AppState>, Path(id): Path<String>) -> Result<Json<Value>> {
    let r = sqlx::query("DELETE FROM node_domains WHERE id = $1").bind(&id).execute(&state.db).await?;
    if r.rows_affected() == 0 {
        return Err(nd_not_found());
    }
    Ok(Json(json!({ "deleted": true })))
}

#[derive(Deserialize)]
struct SyncRequest {
    #[serde(default)]
    cf_domain_id: String,
    #[serde(default)]
    node_id: String,
}

/// 从 Cloudflare 拉取全部 A/AAAA/CNAME 记录写进节点域名表；`node_id` 留空时按 IP 自动匹配。
/// Cloudflare 上已经没有的记录从表里删掉。
async fn sync_node_domains(State(state): State<AppState>, body: Bytes) -> Result<Json<Value>> {
    let req: SyncRequest = serde_json::from_slice(&body)
        .ok()
        .filter(|r: &SyncRequest| !r.cf_domain_id.trim().is_empty())
        .ok_or_else(|| ApiError::bad("cf_domain_id is required"))?;
    let cf_domain_id = req.cf_domain_id.trim();
    let node_id = req.node_id.trim();
    let domain = get_cf_domain(&state.db, cf_domain_id).await?;
    ensure_node(&state.db, node_id).await?;
    let records = domain.client()?.list_dns_records(&domain.zone_id, "", "").await?;

    let ips = node_ip_map(&state.db).await?;
    let assigned = assigned_nodes(&state.db).await?;
    // 同名多条记录（轮询解析）只留一行，优先能匹配到节点的那条
    let mut wanted: BTreeMap<&str, (&DnsRecord, String)> = BTreeMap::new();
    for rec in records.iter().filter(|r| is_node_record(&r.kind) && !r.name.is_empty()) {
        let node = if node_id.is_empty() { pick_node(rec, &ips, &assigned) } else { node_id.to_string() };
        let keep_old = wanted.get(rec.name.as_str()).is_some_and(|(_, n)| !n.is_empty() || node.is_empty());
        if !keep_old {
            wanted.insert(&rec.name, (rec, node));
        }
    }

    let mut tx = state.db.begin().await?;
    let mut synced = Vec::with_capacity(wanted.len());
    for (rec, node) in wanted.values() {
        synced.push(upsert_node_domain(&mut *tx, cf_domain_id, rec, node).await?);
    }
    let names: Vec<String> = wanted.keys().map(|s| s.to_string()).collect();
    sqlx::query("DELETE FROM node_domains WHERE cf_domain_id = $1 AND NOT (fqdn = ANY($2))").bind(cf_domain_id).bind(&names).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({ "synced": synced.len(), "node_domains": synced })))
}

// ─── 全局 Cloudflare 令牌 ───────────────────────────────────────────────

async fn get_cf_token(State(state): State<AppState>) -> Result<Json<Value>> {
    let token = settings::get_or_empty(&state.db, CF_TOKEN_KEY).await?;
    // 只回脱敏后的值；前端原样提交回来时视为没改
    let shown = if token.is_empty() { String::new() } else { mask_token(&token) };
    Ok(Json(json!({ "has_token": !token.is_empty(), "token": shown })))
}

#[derive(Deserialize)]
struct PutCfToken {
    #[serde(default)]
    token: String,
}

async fn put_cf_token(State(state): State<AppState>, JsonBody(body): JsonBody<PutCfToken>) -> Result<Json<Value>> {
    let token = body.token.trim();
    let current = settings::get_or_empty(&state.db, CF_TOKEN_KEY).await?;
    let unchanged = !current.is_empty() && token == mask_token(&current);
    if !unchanged {
        settings::set(&state.db, CF_TOKEN_KEY, token).await?;
    }
    Ok(Json(json!({ "ok": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_like_go() {
        assert_eq!(mask_token("short"), "****");
        assert_eq!(mask_token("12345678"), "****");
        assert_eq!(mask_token("abcd1234567890wxyz"), "abcd****wxyz");
    }

    #[test]
    fn picks_node_by_ip_then_previous_assignment() {
        let ips = HashMap::from([("1.2.3.4".to_string(), "n1".to_string())]);
        let assigned = HashMap::from([("c.example.com".to_string(), "n2".to_string())]);
        let rec = |kind: &str, name: &str, content: &str| DnsRecord { kind: kind.into(), name: name.into(), content: content.into(), ..Default::default() };
        assert_eq!(pick_node(&rec("A", "a.example.com", "1.2.3.4"), &ips, &assigned), "n1");
        assert_eq!(pick_node(&rec("CNAME", "c.example.com", "1.2.3.4"), &ips, &assigned), "n2");
        assert_eq!(pick_node(&rec("A", "x.example.com", "9.9.9.9"), &ips, &assigned), "");
    }
}
