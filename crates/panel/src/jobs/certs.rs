//! 证书：统计各节点需要终止 TLS 的域名（接入地址、面板域名、额外反代），缺的或有效期过了三分之二的
//! 用 ACME DNS-01 申请（90 天的证书第 60 天续；CA 发短期证书时也按比例，不会每轮都重签），存进 `tls_certificates`，再通知节点通道重新下发。
//!
//! 设置项：`acme_directory_url`（缺省 Let's Encrypt 正式环境）、`acme_account_key`（首次自动生成）、
//! `acme_ca_pem`（可选，自建 ACME 服务的根证书）。
//! 联系邮箱取第一个填了 `acme_email` 的节点。

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use tokio_util::sync::CancellationToken;

use crate::acme::{self, AccountKey, Client, Solver};
use crate::model::settings;
use crate::nodecfg::{self, Snapshot};
use crate::state::AppState;

const CHECK_INTERVAL: Duration = Duration::from_secs(3600);
/// 数据有变（如新加了接入地址）后等这么久再检查，合并连续的修改。
const CHANGE_DEBOUNCE: Duration = Duration::from_secs(30);

/// 域名 → (连续失败次数, 最近一次失败时间)。
type Failures = HashMap<String, (u32, DateTime<Utc>)>;

/// 申请失败的域名按 1、2、4…16 小时退避，免得撞上 CA 的失败次数限制。
static FAILURES: Mutex<Option<Failures>> = Mutex::new(None);

pub fn start(state: &AppState, stop: &CancellationToken) {
    let state = state.clone();
    let stop = stop.clone();
    tokio::spawn(async move {
        let mut changes = state.subscribe_changes();
        let mut wait = Duration::from_secs(60);
        loop {
            tokio::select! {
                _ = stop.cancelled() => return,
                _ = tokio::time::sleep(wait) => {}
                r = changes.changed() => {
                    if r.is_err() {
                        return;
                    }
                    tokio::time::sleep(CHANGE_DEBOUNCE).await;
                    changes.borrow_and_update();
                }
            }
            wait = CHECK_INTERVAL;
            if let Err(e) = run(&state, None).await {
                tracing::warn!("证书检查失败: {e}");
            }
        }
    });
}

/// 现在需要证书的域名。
pub fn needed_names(snap: &Snapshot) -> BTreeSet<String> {
    let now = Utc::now();
    snap.nodes.iter().filter(|n| !n.disabled).filter_map(|n| nodecfg::build(snap, &n.id, now)).flat_map(|b| b.tls_names).collect()
}

/// 检查一轮，返回新签发的域名。`solver` 为 None 时用 Cloudflare。
pub async fn run(state: &AppState, solver: Option<&dyn SolverHandle>) -> Result<Vec<String>, String> {
    let db = &state.db;
    let snap = Snapshot::load(db, state.config.listen.port()).await.map_err(|e| e.to_string())?;
    let needed = needed_names(&snap);
    let have: HashMap<String, (DateTime<Utc>, DateTime<Utc>)> =
        sqlx::query_as::<_, (String, DateTime<Utc>, DateTime<Utc>)>("SELECT name, issued_at, not_after FROM tls_certificates")
            .fetch_all(db)
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|(n, issued, until)| (n, (issued, until)))
            .collect();
    let now = Utc::now();
    let due: Vec<String> =
        needed.into_iter().filter(|n| have.get(n).is_none_or(|(issued, until)| renew_due(*issued, *until, now))).filter(|n| backoff_over(n, now)).collect();
    if due.is_empty() {
        return Ok(vec![]);
    }

    let client = connect(state).await?;
    let cf;
    let solver: &dyn SolverHandle = match solver {
        Some(s) => s,
        None => {
            cf = acme::cloudflare::CloudflareSolver::load(db).await.map_err(|e| e.to_string())?;
            &cf
        }
    };
    let mut issued = vec![];
    for name in due {
        match solver.issue(&client, &name).await {
            Ok(cert) => {
                sqlx::query(
                    "INSERT INTO tls_certificates (name, chain, key, not_after, issued_at) VALUES ($1, $2, $3, $4, now())
                     ON CONFLICT (name) DO UPDATE SET chain = EXCLUDED.chain, key = EXCLUDED.key, not_after = EXCLUDED.not_after, issued_at = EXCLUDED.issued_at",
                )
                .bind(&name)
                .bind(&cert.chain_pem)
                .bind(&cert.key_pem)
                .bind(cert.not_after)
                .execute(db)
                .await
                .map_err(|e| e.to_string())?;
                FAILURES.lock().get_or_insert_default().remove(&name);
                tracing::info!(%name, not_after = %cert.not_after, "证书已签发");
                issued.push(name);
            }
            Err(e) => {
                let mut f = FAILURES.lock();
                let entry = f.get_or_insert_default().entry(name.clone()).or_insert((0, now));
                *entry = (entry.0 + 1, now);
                tracing::warn!(%name, failures = entry.0, "证书申请失败: {e}");
            }
        }
    }
    if !issued.is_empty() {
        state.nodes_changed();
    }
    Ok(issued)
}

/// 有效期过了三分之二，或只剩不到一天。
fn renew_due(issued: DateTime<Utc>, not_after: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    let lifetime = (not_after - issued).max(chrono::Duration::zero());
    now >= issued + lifetime * 2 / 3 || not_after - now < chrono::Duration::days(1)
}

fn backoff_over(name: &str, now: DateTime<Utc>) -> bool {
    let f = FAILURES.lock();
    match f.as_ref().and_then(|m| m.get(name)) {
        None => true,
        Some((n, at)) => now - *at >= chrono::Duration::hours(1i64 << (n - 1).min(4)).min(chrono::Duration::hours(24)),
    }
}

async fn connect(state: &AppState) -> Result<Client, String> {
    let db = &state.db;
    let key = match settings::get(db, "acme_account_key").await.map_err(|e| e.to_string())? {
        Some(k) if !k.is_empty() => AccountKey::from_pkcs8(&B64.decode(k.trim()).map_err(|e| format!("acme_account_key: {e}"))?).map_err(|e| e.to_string())?,
        _ => {
            let k = AccountKey::generate().map_err(|e| e.to_string())?;
            settings::set(db, "acme_account_key", &B64.encode(k.pkcs8())).await.map_err(|e| e.to_string())?;
            k
        }
    };
    let directory =
        settings::get(db, "acme_directory_url").await.map_err(|e| e.to_string())?.filter(|s| !s.is_empty()).unwrap_or_else(|| acme::LETS_ENCRYPT.into());
    let email: Option<String> = sqlx::query_scalar("SELECT acme_email FROM nodes WHERE COALESCE(acme_email, '') <> '' ORDER BY id LIMIT 1")
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?;
    // RFC 8555 6.1：ACME 请求要带 User-Agent
    let mut http = reqwest::Client::builder().timeout(Duration::from_secs(30)).user_agent(concat!("pulse-panel/", env!("CARGO_PKG_VERSION")));
    // 自建的 ACME 服务（或测试用的 Pebble）用私有根证书
    if let Some(pem) = settings::get(db, "acme_ca_pem").await.map_err(|e| e.to_string())?.filter(|s| !s.trim().is_empty()) {
        http = http.add_root_certificate(reqwest::Certificate::from_pem(pem.as_bytes()).map_err(|e| format!("acme_ca_pem: {e}"))?);
    }
    let http = http.build().map_err(|e| e.to_string())?;
    Client::connect(&directory, key, email.as_deref(), http).await.map_err(|e| e.to_string())
}

/// 让任务对“用什么写验证记录”不挑：生产用 Cloudflare，测试换成测试 DNS 服务。
pub trait SolverHandle: Sync {
    fn issue<'a>(&'a self, client: &'a Client, name: &'a str) -> std::pin::Pin<Box<dyn Future<Output = Result<acme::Issued, acme::Error>> + Send + 'a>>;
}

impl<S: Solver + Send> SolverHandle for S {
    fn issue<'a>(&'a self, client: &'a Client, name: &'a str) -> std::pin::Pin<Box<dyn Future<Output = Result<acme::Issued, acme::Error>> + Send + 'a>> {
        Box::pin(client.issue(name, self))
    }
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone, Utc};

    use super::renew_due;

    #[test]
    fn renews_after_two_thirds_of_the_lifetime() {
        let t0 = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let d = Duration::days;
        // 90 天的证书：第 60 天起续
        assert!(!renew_due(t0, t0 + d(90), t0 + d(59)));
        assert!(renew_due(t0, t0 + d(90), t0 + d(60)));
        // 6 天的短期证书：第 4 天起续，不是一签下来就续
        assert!(!renew_due(t0, t0 + d(6), t0 + d(1)));
        assert!(renew_due(t0, t0 + d(6), t0 + d(4)));
        // 签发时间不对（比到期还晚）时按剩余时间兜底
        assert!(renew_due(t0 + d(10), t0 + d(5), t0 + d(5) - Duration::hours(1)));
    }
}
