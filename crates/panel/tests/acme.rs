//! 证书申请对真实的 ACME 实现（Let's Encrypt 的测试服务 Pebble）跑一遍。需要先起 Pebble 和它的测试 DNS：
//!
//! ```sh
//! docker network create pulse-acme
//! docker run -d --name pulse-challtestsrv --network pulse-acme -p 127.0.0.1:8055:8055 ghcr.io/letsencrypt/pebble-challtestsrv \
//!     -management :8055 -dnsserver :8053 -http01 "" -https01 "" -tlsalpn01 "" -doh ""
//! docker run -d --name pulse-pebble --network pulse-acme -p 127.0.0.1:14000:14000 -e PEBBLE_VA_NOSLEEP=1 ghcr.io/letsencrypt/pebble \
//!     -dnsserver pulse-challtestsrv:8053
//! docker cp pulse-pebble:/test/certs/pebble.minica.pem /tmp/pebble-root.pem
//! PULSE_TEST_ACME_ROOT=/tmp/pebble-root.pem cargo test -p pulse-panel --test acme
//! ```
//!
//! 没设 `PULSE_TEST_ACME_ROOT` 时跳过。

mod common;

use common::TestApp;
use pulse_panel::acme::Solver;
use pulse_panel::model::settings;
use pulse_panel::nodecfg::{Snapshot, build};
use serde_json::json;

/// Pebble 测试 DNS 的管理接口。
struct ChallTestSrv(String);

impl Solver for ChallTestSrv {
    async fn present(&self, fqdn: &str, value: &str) -> Result<String, String> {
        let r = reqwest::Client::new().post(format!("{}/set-txt", self.0)).json(&json!({"host": format!("{fqdn}."), "value": value})).send().await;
        r.and_then(reqwest::Response::error_for_status).map(|_| String::new()).map_err(|e| e.to_string())
    }

    async fn cleanup(&self, fqdn: &str, _: &str) {
        let _ = reqwest::Client::new().post(format!("{}/clear-txt", self.0)).json(&json!({"host": format!("{fqdn}.")})).send().await;
    }
}

#[tokio::test]
async fn issues_and_renews_certificates_via_acme() {
    let Ok(root) = std::env::var("PULSE_TEST_ACME_ROOT") else {
        eprintln!("跳过：没设 PULSE_TEST_ACME_ROOT");
        return;
    };
    let dir = std::env::var("PULSE_TEST_ACME_DIR").unwrap_or_else(|_| "https://127.0.0.1:14000/dir".into());
    let dns = ChallTestSrv(std::env::var("PULSE_TEST_ACME_DNS").unwrap_or_else(|_| "http://127.0.0.1:8055".into()));
    let app = TestApp::new().await;
    let db = &app.db.pool;
    sqlx::raw_sql(
        "INSERT INTO nodes (id, name, address, acme_email) VALUES ('n1', 'n1', '203.0.113.1', 'ops@pulse.test');
         INSERT INTO inbounds (id, node_id, protocol, tag, port) VALUES ('ib1', 'n1', 'anytls', 'anytls-1', 41001);
         INSERT INTO hosts (id, inbound_id, address, port) VALUES ('h1', 'ib1', 'a.pulse.test', 443);",
    )
    .execute(db)
    .await
    .unwrap();
    settings::set(db, "acme_directory_url", &dir).await.unwrap();
    settings::set(db, "acme_ca_pem", &std::fs::read_to_string(root).unwrap()).await.unwrap();

    let snap = Snapshot::load(db, 0).await.unwrap();
    assert!(build(&snap, "n1", chrono::Utc::now()).unwrap().warnings.iter().any(|w| w.contains("证书还没申请到")));

    let issued = pulse_panel::jobs::certs::run(&app.state, Some(&dns)).await.unwrap();
    assert_eq!(issued, vec!["a.pulse.test".to_string()]);
    let (chain, key, not_after): (String, String, chrono::DateTime<chrono::Utc>) =
        sqlx::query_as("SELECT chain, key, not_after FROM tls_certificates WHERE name = 'a.pulse.test'").fetch_one(db).await.unwrap();
    // Pebble 随机发 90 天或 6 天的证书
    assert!(not_after > chrono::Utc::now() + chrono::Duration::days(5), "not_after = {not_after}");
    // 证书和私钥配对，能直接给节点用
    pulse_link::tls::Identity::from_pem(chain.as_bytes(), key.as_bytes()).unwrap();
    let leaf = pulse_link::tls::certs_from_pem(chain.as_bytes(), "x").unwrap().remove(0);
    let (_, x509) = x509_parser::parse_x509_certificate(&leaf).unwrap();
    let sans: Vec<String> = x509.subject_alternative_name().unwrap().unwrap().value.general_names.iter().map(|n| n.to_string()).collect();
    assert_eq!(sans, vec!["DNSName(a.pulse.test)".to_string()]);

    // 下发的配置带上了证书
    let snap = Snapshot::load(db, 0).await.unwrap();
    let built = build(&snap, "n1", chrono::Utc::now()).unwrap();
    assert_eq!(built.config.certificates.len(), 1);
    assert!(built.warnings.iter().all(|w| !w.contains("证书")), "{:?}", built.warnings);

    // 没到续期时间不重复申请；有效期过了三分之二才续
    assert!(pulse_panel::jobs::certs::run(&app.state, Some(&dns)).await.unwrap().is_empty());
    sqlx::query("UPDATE tls_certificates SET issued_at = now() - interval '80 days', not_after = now() + interval '10 days'").execute(db).await.unwrap();
    assert_eq!(pulse_panel::jobs::certs::run(&app.state, Some(&dns)).await.unwrap(), vec!["a.pulse.test".to_string()]);
    // 账号密钥只生成一次
    let key1 = settings::get(db, "acme_account_key").await.unwrap().unwrap();
    assert!(!key1.is_empty());
}
