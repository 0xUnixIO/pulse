//! 订阅地址 `/sub/<令牌>`，客户端定时拉取，无需登录。

use std::collections::HashSet;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::Engine;

use crate::error::ApiResult;
use crate::http::ClientIp;
use crate::model::{Host, Inbound, User, UserInbound};
use crate::state::AppState;
use crate::subscription::{self, Entry};

/// 每个用户保留最近这么多条订阅访问记录。
const KEEP_ACCESS_LOGS: i64 = 50;

pub fn routes() -> Router<AppState> {
    Router::new().route("/sub/{token}", get(sub)).route("/sub/{token}/", get(sub))
}

async fn sub(State(state): State<AppState>, Path(token): Path<String>, ClientIp(ip): ClientIp, headers: HeaderMap) -> ApiResult<Response> {
    let Some(user) = User::by_sub_token(&state.db, &token).await?.filter(|_| !token.is_empty()) else {
        return Ok((StatusCode::NOT_FOUND, "404 page not found\n").into_response());
    };
    let ua = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let db = state.db.clone();
    let uid = user.id.clone();
    tokio::spawn(async move {
        if let Err(e) = log_access(&db, &uid, &ip.to_string(), &ua).await {
            tracing::warn!("记录订阅访问失败: {e}");
        }
    });

    let mut h = HeaderMap::new();
    h.insert("subscription-userinfo", HeaderValue::from_str(&userinfo(&user)).unwrap_or(HeaderValue::from_static("")));
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    // 停用、到期、超流量：空订阅，但仍带流量信息
    if !user.enabled_at(chrono::Utc::now()) {
        return Ok((h, "").into_response());
    }
    let links = user_links(&state, &user).await?;
    h.insert("profile-update-interval", HeaderValue::from_static("12"));
    if let Some(next) = crate::domain::users::next_traffic_reset_at(&user)
        && let Ok(v) = HeaderValue::from_str(&next.format("%Y-%m-%dT%H:%M:%SZ").to_string())
    {
        h.insert("profile-next-renewal", v);
    }
    let body = base64::engine::general_purpose::STANDARD.encode(links.join("\n"));
    Ok((h, body).into_response())
}

/// 用户当前可用的全部链接（不含已停用节点、用户自己排除的线路）。
pub async fn user_links(state: &AppState, user: &User) -> sqlx::Result<Vec<String>> {
    let accesses = UserInbound::select(
        &state.db,
        "user_id = $1 AND NOT EXISTS (SELECT 1 FROM inbounds ib JOIN nodes n ON n.id = ib.node_id WHERE ib.id = user_inbounds.inbound_id AND n.disabled)
         ORDER BY id",
        &[&user.id],
    )
    .await?;
    let excluded: HashSet<String> =
        sqlx::query_scalar("SELECT host_id FROM user_host_exclusions WHERE user_id = $1").bind(&user.id).fetch_all(&state.db).await?.into_iter().collect();
    let mut inbounds: Vec<Inbound> = Vec::new();
    let mut hosts: Vec<Vec<Host>> = Vec::new();
    let mut seen = HashSet::new();
    for acc in &accesses {
        if !seen.insert(acc.inbound_id.clone()) {
            continue;
        }
        let Some(ib) = Inbound::get(&state.db, &acc.inbound_id).await? else {
            continue;
        };
        let hs = Host::select(&state.db, "inbound_id = $1 ORDER BY id", &[&ib.id]).await?;
        hosts.push(hs.into_iter().filter(|h| !excluded.contains(&h.id)).collect());
        inbounds.push(ib);
    }
    let entries = inbounds.iter().zip(&hosts).flat_map(|(ib, hs)| hs.iter().map(move |h| Entry { inbound: ib, host: h })).collect();
    Ok(subscription::links(user, entries))
}

fn userinfo(u: &User) -> String {
    let mut parts = vec![format!("upload={}", u.upload_bytes), format!("download={}", u.download_bytes)];
    if u.traffic_limit > 0 {
        parts.push(format!("total={}", u.traffic_limit));
    }
    if let Some(e) = u.expire_at {
        parts.push(format!("expire={}", e.timestamp()));
    }
    parts.join("; ")
}

async fn log_access(db: &sqlx::PgPool, user_id: &str, ip: &str, ua: &str) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO sub_access_logs (user_id, ip, user_agent, accessed_at) VALUES ($1, $2, $3, $4)")
        .bind(user_id)
        .bind(ip)
        .bind(ua)
        .bind(crate::time::format_secs(chrono::Utc::now()))
        .execute(db)
        .await?;
    sqlx::query(
        "DELETE FROM sub_access_logs WHERE user_id = $1 AND id NOT IN
            (SELECT id FROM sub_access_logs WHERE user_id = $1 ORDER BY id DESC LIMIT $2)",
    )
    .bind(user_id)
    .bind(KEEP_ACCESS_LOGS)
    .execute(db)
    .await?;
    Ok(())
}
