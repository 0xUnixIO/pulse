//! 仪表盘总览（`/v1/stats`）：用户、节点、工单的数量和提醒。
//!
//! 流量图表（每日流量、节点分布、排行、实测对比）都在 Grafana，数据由 `metrics` 导出，这里不再重复画。

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;

use crate::error::ApiResult;
use crate::model::user::{STATUS_ACTIVE, STATUS_DISABLED, STATUS_EXPIRED, STATUS_LIMITED};
use crate::model::{Node, User};
use crate::state::AppState;

/// 这么久之内有流量算在线（用量每 30 秒入账一次）。
const ONLINE_WINDOW_SECS: i64 = 180;

/// 管理后台接口（要管理员登录）。
pub fn routes() -> Router<AppState> {
    Router::new().route("/v1/stats", get(summary))
}

/// 公开接口（不要管理员登录）。
pub fn public_routes() -> Router<AppState> {
    Router::new()
}

#[derive(Default, Serialize)]
struct Summary {
    nodes_count: usize,
    users_count: usize,
    online_users_count: usize,
    active_users_count: usize,
    disabled_users_count: usize,
    expired_users_count: usize,
    limited_users_count: usize,
    /// 7 天内到期的正常用户。
    expiring_users_count: usize,
    total_connections: i64,
    total_devices: i64,
    open_tickets_count: i64,
    /// 后台首页"流量图表"链接，没配时为空。
    grafana_url: String,
}

fn build(nodes: &[Node], users: &[User], now: DateTime<Utc>) -> Summary {
    let mut s = Summary { nodes_count: nodes.len(), users_count: users.len(), ..Default::default() };
    let expiring_before = now + Duration::days(7);
    for u in users {
        if u.online_at.is_some_and(|t| (now - t).num_seconds() <= ONLINE_WINDOW_SECS) {
            s.online_users_count += 1;
        }
        s.total_connections += u.connections;
        s.total_devices += u.devices;
        match u.effective_status_at(now) {
            STATUS_ACTIVE => {
                s.active_users_count += 1;
                if u.expire_at.is_some_and(|e| e > now && e < expiring_before) {
                    s.expiring_users_count += 1;
                }
            }
            STATUS_DISABLED => s.disabled_users_count += 1,
            STATUS_EXPIRED => s.expired_users_count += 1,
            STATUS_LIMITED => s.limited_users_count += 1,
            _ => {}
        }
    }
    s
}

async fn summary(State(state): State<AppState>) -> ApiResult<Json<Summary>> {
    let now = Utc::now();
    let nodes: Vec<Node> = Node::select(&state.db, "TRUE ORDER BY id", &[]).await?.into_iter().filter(|n| !n.disabled).collect();
    let users = User::select(&state.db, "is_admin = FALSE ORDER BY id", &[]).await?;
    let mut s = build(&nodes, &users, now);
    s.open_tickets_count = sqlx::query_scalar("SELECT COUNT(*) FROM tickets WHERE status = 'open'").fetch_one(&state.db).await?;
    s.grafana_url = state.config.grafana_url.clone();
    Ok(Json(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_and_reminders() {
        let now = crate::time::parse("2026-12-18T12:00:00Z").unwrap();
        let nodes = vec![Node { id: "n1".into(), name: "Tokyo".into(), ..Default::default() }];
        let recent = Some(now - Duration::minutes(1));
        let stale = Some(now - Duration::minutes(10));
        let users = vec![
            User {
                id: "u1".into(),
                status: "active".into(),
                online_at: recent,
                expire_at: Some(now + Duration::days(3)),
                connections: 3,
                devices: 2,
                ..Default::default()
            },
            User { id: "u2".into(), status: "active".into(), traffic_limit: 70, used_bytes: 80, online_at: recent, ..Default::default() },
            User { id: "u3".into(), status: "disabled".into(), online_at: stale, ..Default::default() },
            User { id: "u4".into(), status: "disabled".into(), ..Default::default() },
        ];
        let s = build(&nodes, &users, now);
        assert_eq!((s.nodes_count, s.users_count), (1, 4));
        assert_eq!((s.active_users_count, s.limited_users_count, s.disabled_users_count, s.expired_users_count), (1, 1, 2, 0));
        assert_eq!((s.online_users_count, s.expiring_users_count), (2, 1));
        assert_eq!((s.total_connections, s.total_devices), (3, 2));
    }
}
