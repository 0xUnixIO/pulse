//! 用 Cloudflare 写 DNS-01 验证记录。域名所在的 zone：先看“域名”页登记的 zone（各带令牌），
//! 再用全局 Cloudflare 令牌列出它能管的 zone，取后缀最长的匹配。

use std::time::Duration;

use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::OnceCell;

use crate::cloudflare::{Client, DnsRecord};

pub struct CloudflareSolver {
    /// (zone 名, zone id, 令牌)
    registered: Vec<(String, String, String)>,
    global: Option<String>,
    global_zones: OnceCell<Vec<(String, String)>>,
    /// 写完记录后确认公共解析已能查到；测试里关掉。
    check_propagation: bool,
}

impl CloudflareSolver {
    pub async fn load(db: &PgPool) -> sqlx::Result<Self> {
        let registered: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT lower(zone_name), zone_id, cf_token FROM cf_domains
             WHERE COALESCE(zone_name, '') <> '' AND COALESCE(zone_id, '') <> '' AND COALESCE(cf_token, '') <> ''",
        )
        .fetch_all(db)
        .await?;
        let global = crate::model::settings::get(db, "cf_token").await?.filter(|t| !t.is_empty());
        Ok(Self { registered, global, global_zones: OnceCell::new(), check_propagation: true })
    }

    pub fn without_propagation_check(mut self) -> Self {
        self.check_propagation = false;
        self
    }

    /// 管这个名字的 zone：(zone id, 令牌)。
    async fn zone_for(&self, fqdn: &str) -> Result<(String, String), String> {
        let name = fqdn.trim_end_matches('.').to_ascii_lowercase();
        if let Some((_, id, token)) = self.registered.iter().filter(|(z, _, _)| covers(z, &name)).max_by_key(|(z, _, _)| z.len()) {
            return Ok((id.clone(), token.clone()));
        }
        let token = self.global.as_ref().ok_or_else(|| format!("{name} 不在已登记的 Cloudflare 域名里，也没设置全局 Cloudflare 令牌"))?;
        let zones = self
            .global_zones
            .get_or_try_init(|| async {
                let zones = Client::new(token).list_zones().await.map_err(|e| e.to_string())?;
                Ok::<_, String>(zones.into_iter().map(|z| (z.name.to_ascii_lowercase(), z.id)).collect())
            })
            .await?;
        let (_, id) =
            zones.iter().filter(|(z, _)| covers(z, &name)).max_by_key(|(z, _)| z.len()).ok_or_else(|| format!("Cloudflare 令牌管不到 {name} 所在的域名"))?;
        Ok((id.clone(), token.clone()))
    }
}

fn covers(zone: &str, name: &str) -> bool {
    name == zone || name.ends_with(&format!(".{zone}"))
}

impl super::Solver for CloudflareSolver {
    async fn present(&self, fqdn: &str, value: &str) -> Result<String, String> {
        let (zone, token) = self.zone_for(fqdn).await?;
        let record = DnsRecord {
            kind: "TXT".into(),
            name: fqdn.to_string(),
            content: value.to_string(),
            ttl: 60,
            comment: Some("pulse ACME 验证，自动删除".into()),
            ..Default::default()
        };
        let created = Client::new(&token).create_dns_record(&zone, &record).await.map_err(|e| e.to_string())?;
        if self.check_propagation {
            wait_visible(fqdn, value).await;
        }
        Ok(format!("{zone}/{}", created.id))
    }

    async fn cleanup(&self, fqdn: &str, handle: &str) {
        let Some((zone, id)) = handle.split_once('/') else { return };
        let token = match self.zone_for(fqdn).await {
            Ok((_, t)) => t,
            Err(e) => return tracing::warn!("删验证记录 {fqdn}: {e}"),
        };
        if let Err(e) = Client::new(&token).delete_dns_record(zone, id).await {
            tracing::warn!("删验证记录 {fqdn} 失败（可在 Cloudflare 手动删）: {e}");
        }
    }
}

/// 等公共解析（1.1.1.1 的 DoH）能查到这条 TXT，最多 60 秒；查不到也继续，交给 CA 去验。
async fn wait_visible(fqdn: &str, value: &str) {
    let http = reqwest::Client::builder().timeout(Duration::from_secs(5)).build().unwrap_or_default();
    for _ in 0..20 {
        let r =
            http.get("https://cloudflare-dns.com/dns-query").query(&[("name", fqdn), ("type", "TXT")]).header("accept", "application/dns-json").send().await;
        if let Ok(r) = r
            && let Ok(v) = r.json::<Value>().await
            && v["Answer"].as_array().is_some_and(|a| a.iter().any(|x| x["data"].as_str().is_some_and(|d| d.trim_matches('"') == value)))
        {
            return;
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
    tracing::info!("{fqdn} 的验证记录 60 秒内公共解析还查不到，先请 CA 验证");
}

#[cfg(test)]
mod tests {
    use super::covers;

    #[test]
    fn zone_matching() {
        assert!(covers("example.com", "_acme-challenge.a.example.com"));
        assert!(covers("example.com", "example.com"));
        assert!(!covers("example.com", "_acme-challenge.a.xexample.com"));
        assert!(!covers("example.net", "panel.example.netx"));
    }
}
