//! 给 Grafana 的指标（Prometheus 文本格式）。只在本机端口提供（默认 127.0.0.1:9102），
//! 由同一台机器上的推送代理读取后推到监控机；面板对外的端口上没有这个接口。
//!
//! 只放用量和运行状态：不放访问记录（来源 IP、访问目标）、订单金额、密钥、订阅链接。

use std::collections::HashMap;
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::atomic::Ordering::Relaxed;

use axum::Router;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use chrono::{DateTime, Utc};
use tokio_util::sync::CancellationToken;

use crate::model::{Node, User};
use crate::state::AppState;

/// 这么久之内有流量算在线（与仪表盘一致）。
const ONLINE_WINDOW_SECS: i64 = 180;

/// 在 `addr` 上提供 `/metrics`，直到 `stop`。
pub async fn serve(addr: SocketAddr, state: AppState, stop: CancellationToken) {
    if !addr.ip().is_loopback() {
        tracing::warn!(%addr, "指标端口不是本机地址，里面有每个用户的用量，确认外面连不进来");
    }
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!(%addr, "指标端口监听失败: {e}");
            return;
        }
    };
    let app = Router::new().route("/metrics", get(handler)).with_state(state);
    if let Err(e) = axum::serve(listener, app).with_graceful_shutdown(stop.cancelled_owned()).await {
        tracing::error!("指标端口: {e}");
    }
}

async fn handler(State(state): State<AppState>) -> impl IntoResponse {
    match render(&state, Utc::now()).await {
        Ok(body) => (StatusCode::OK, [(header::CONTENT_TYPE, "text/plain; version=0.0.4")], body),
        Err(e) => {
            tracing::warn!("生成指标: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, [(header::CONTENT_TYPE, "text/plain")], String::new())
        }
    }
}

pub async fn render(state: &AppState, now: DateTime<Utc>) -> sqlx::Result<String> {
    let users = User::select(&state.db, "is_admin = false", &[]).await?;
    let nodes = Node::select(&state.db, "true", &[]).await?;
    let nic: Vec<(String, String, i64, i64, i64)> = sqlx::query_as(
        "SELECT user_id, kind, SUM(up_bytes)::int8, SUM(down_bytes)::int8, SUM(payload_bytes)::int8 FROM usage_daily WHERE kind IN ('user', 'relay') GROUP BY 1, 2",
    )
    .fetch_all(&state.db)
    .await?;
    let by_node: Vec<(String, String, i64, i64)> = sqlx::query_as(
        "SELECT u.username, n.name, SUM(d.up_bytes)::int8, SUM(d.down_bytes)::int8
         FROM usage_daily d JOIN users u ON u.id = d.user_id JOIN nodes n ON n.id = d.node_id
         WHERE d.kind IN ('user', 'relay') AND u.is_admin = false GROUP BY 1, 2 ORDER BY 1, 2",
    )
    .fetch_all(&state.db)
    .await?;
    let certs: Vec<(String, DateTime<Utc>)> = sqlx::query_as("SELECT name, not_after FROM tls_certificates").fetch_all(&state.db).await?;
    let online_nodes = state.hub.online_ids();

    let mut m = Metrics::default();
    m.sample("pulse_panel_info", "gauge", "面板程序版本", &[("version", env!("CARGO_PKG_VERSION"))], 1.0);

    let online = |u: &User| u.online_at.is_some_and(|t| (now - t).num_seconds() < ONLINE_WINDOW_SECS);
    let mut by_status: HashMap<&str, u64> = HashMap::new();
    for u in &users {
        *by_status.entry(u.status.as_str()).or_default() += 1;
    }
    let mut statuses: Vec<_> = by_status.into_iter().collect();
    statuses.sort();
    for (status, n) in statuses {
        m.sample("pulse_users", "gauge", "用户数，按状态（不含管理员）", &[("status", status)], n as f64);
    }
    m.sample("pulse_users_online", "gauge", "最近 3 分钟有流量的用户数", &[], users.iter().filter(|u| online(u)).count() as f64);

    // 每个用户。用户名作标签；流量重置后计费累计值归零，按计数器重置处理。
    let mut users_sorted: Vec<&User> = users.iter().collect();
    users_sorted.sort_by(|a, b| a.username.cmp(&b.username));
    for u in &users_sorted {
        m.sample("pulse_user_info", "gauge", "用户状态", &[("user", &u.username), ("status", &u.status)], 1.0);
    }
    for u in &users_sorted {
        for (dir, v) in [("up", u.upload_bytes), ("down", u.download_bytes)] {
            m.sample(
                "pulse_user_billed_bytes_total",
                "counter",
                "计费流量（网卡实测 × 线路倍率），自上次重置",
                &[("user", &u.username), ("dir", dir)],
                v as f64,
            );
        }
    }
    for u in &users_sorted {
        for (dir, v) in [("up", u.raw_upload_bytes), ("down", u.raw_download_bytes)] {
            m.sample("pulse_user_raw_bytes_total", "counter", "原始流量（网卡实测，不乘倍率），自上次重置", &[("user", &u.username), ("dir", dir)], v as f64);
        }
    }
    let names: HashMap<&str, &str> = users.iter().map(|u| (u.id.as_str(), u.username.as_str())).collect();
    let mut payload_rows: Vec<(&str, i64)> =
        nic.iter().filter(|r| r.1 == "user").filter_map(|(id, _, _, _, p)| names.get(id.as_str()).map(|n| (*n, *p))).collect();
    payload_rows.sort();
    for (user, v) in payload_rows {
        m.sample("pulse_user_payload_bytes_total", "counter", "代理数据（用户实际传的内容，不含包头和封装），本周期", &[("user", user)], v as f64);
    }
    let mut nic_rows: Vec<(&str, &str, i64, i64)> =
        nic.iter().filter_map(|(id, kind, rx, tx, _)| names.get(id.as_str()).map(|n| (*n, if kind == "user" { "own" } else { "relay" }, *rx, *tx))).collect();
    nic_rows.sort();
    for (user, part, up, down) in nic_rows {
        for (dir, v) in [("up", up), ("down", down)] {
            m.sample(
                "pulse_user_nic_bytes_total",
                "counter",
                "网卡实测流量（本周期，不乘倍率）：own 是用户连接在直连/落地节点上的字节，relay 是分到的中转那一跳",
                &[("user", user), ("part", part), ("dir", dir)],
                v as f64,
            );
        }
    }
    for (user, node, up, down) in &by_node {
        for (dir, v) in [("up", up), ("down", down)] {
            m.sample(
                "pulse_user_node_bytes_total",
                "counter",
                "用户在每个节点上的流量（本周期，不乘倍率），看某个节点被谁占用",
                &[("user", user), ("node", node), ("dir", dir)],
                *v as f64,
            );
        }
    }
    for u in &users_sorted {
        m.sample("pulse_user_traffic_limit_bytes", "gauge", "流量上限，0 表示不限", &[("user", &u.username)], u.traffic_limit as f64);
    }
    for u in &users_sorted {
        m.sample("pulse_user_used_bytes", "gauge", "已用计费流量，自上次重置", &[("user", &u.username)], u.used_bytes as f64);
    }
    for u in &users_sorted {
        m.sample("pulse_user_online", "gauge", "最近 3 分钟有没有流量", &[("user", &u.username)], f64::from(u8::from(online(u))));
    }
    for u in &users_sorted {
        m.sample("pulse_user_connections", "gauge", "当前连接数（各节点合计）", &[("user", &u.username)], u.connections as f64);
    }
    for u in &users_sorted {
        m.sample("pulse_user_devices", "gauge", "当前设备数（来源 IP 去重）", &[("user", &u.username)], u.devices as f64);
    }
    for u in &users_sorted {
        if let Some(t) = u.expire_at {
            m.sample("pulse_user_expire_timestamp_seconds", "gauge", "到期时间", &[("user", &u.username)], t.timestamp() as f64);
        }
    }

    // 节点（面板这边看到的）
    let mut nodes: Vec<&Node> = nodes.iter().filter(|n| !n.disabled).collect();
    nodes.sort_by(|a, b| a.name.cmp(&b.name));
    for n in &nodes {
        let up = f64::from(u8::from(online_nodes.contains(&n.id)));
        m.sample("pulse_node_connected", "gauge", "节点与面板的长连接是否在线", &[("node", &n.name)], up);
    }

    let mut certs = certs;
    certs.sort();
    for (name, not_after) in &certs {
        m.sample("pulse_cert_expiry_timestamp_seconds", "gauge", "面板签发的 TLS 证书到期时间", &[("name", name)], not_after.timestamp() as f64);
    }
    let hub = &state.hub.metrics;
    m.sample("pulse_hub_reconnect_total", "counter", "节点重连次数", &[], hub.reconnect_total.load(Relaxed) as f64);
    m.sample("pulse_hub_usage_reports_total", "counter", "收到的用量报告", &[], hub.push_usage_total.load(Relaxed) as f64);
    Ok(m.out)
}

/// 同名指标必须连续输出，只在第一次出现时写 HELP/TYPE。
#[derive(Default)]
struct Metrics {
    out: String,
    last: &'static str,
}

impl Metrics {
    fn sample(&mut self, name: &'static str, kind: &str, help: &str, labels: &[(&str, &str)], v: f64) {
        if self.last != name {
            let _ = writeln!(self.out, "# HELP {name} {help}\n# TYPE {name} {kind}");
            self.last = name;
        }
        self.out.push_str(name);
        if !labels.is_empty() {
            self.out.push('{');
            for (i, (k, val)) in labels.iter().enumerate() {
                if i > 0 {
                    self.out.push(',');
                }
                let _ = write!(self.out, "{k}=\"{}\"", escape(val));
            }
            self.out.push('}');
        }
        let _ = writeln!(self.out, " {v}");
    }
}

/// 标签值转义：反斜杠、双引号、换行。
fn escape(v: &str) -> String {
    v.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_escaped_and_help_written_once() {
        let mut m = Metrics::default();
        m.sample("x_total", "counter", "说明", &[("user", "a\"b\\c")], 1.0);
        m.sample("x_total", "counter", "说明", &[("user", "d")], 2.0);
        assert_eq!(m.out, "# HELP x_total 说明\n# TYPE x_total counter\nx_total{user=\"a\\\"b\\\\c\"} 1\nx_total{user=\"d\"} 2\n");
    }
}
