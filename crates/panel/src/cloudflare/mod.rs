//! Cloudflare API（域名列表、DNS 记录），供域名管理页使用。
//!
//! 响应都是 `{success, errors, result, result_info}` 信封：`success` 为假时把 `errors` 拼成错误信息，
//! 前端原样显示给管理员。列表接口自动翻页。

use std::sync::{LazyLock, OnceLock};
use std::time::Duration;

use reqwest::Method;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const DEFAULT_API_BASE: &str = "https://api.cloudflare.com/client/v4";
/// 与 Go 相同：最多翻 100 页。
const MAX_PAGES: u32 = 100;
const MAX_BODY: usize = 10 << 20;

static API_BASE: OnceLock<String> = OnceLock::new();

static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
    let mut b = reqwest::Client::builder().timeout(Duration::from_secs(30));
    // 测试改了 API 地址时不留空闲连接：每个测试跑在自己的运行时里，前一个测试留下的连接已经失效
    if API_BASE.get().is_some() {
        b = b.pool_max_idle_per_host(0);
    }
    b.build().unwrap_or_default()
});

/// 改用另一个 API 地址（测试里指向本地的假 Cloudflare）。进程内只生效一次。
pub fn set_api_base(base: impl Into<String>) {
    let _ = API_BASE.set(base.into().trim_end_matches('/').to_string());
}

fn api_base() -> &'static str {
    API_BASE.get().map_or(DEFAULT_API_BASE, String::as_str)
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Zone {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub status: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DnsRecord {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub content: String,
    /// 1 表示自动。
    #[serde(default)]
    pub ttl: i64,
    #[serde(default)]
    pub proxied: bool,
    /// Cloudflare 控制台里的备注。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

/// 调用失败：网络错误或 Cloudflare 返回的错误，文本直接给管理员看。
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Error(pub String);

#[derive(Deserialize)]
struct Envelope {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    errors: Vec<ApiError>,
    #[serde(default)]
    result: Value,
    #[serde(default)]
    result_info: Option<ResultInfo>,
}

#[derive(Deserialize)]
struct ApiError {
    #[serde(default)]
    code: i64,
    #[serde(default)]
    message: String,
}

#[derive(Deserialize)]
struct ResultInfo {
    #[serde(default)]
    total_pages: u32,
}

fn format_errors(errs: &[ApiError]) -> String {
    if errs.is_empty() {
        return "未知错误".into();
    }
    errs.iter().map(|e| format!("[{}] {}", e.code, e.message)).collect::<Vec<_>>().join("; ")
}

/// Cloudflare 的 zone id、记录 id 都是十六进制串；只放行安全字符，免得拼进路径后改变请求的含义。
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub struct Client {
    token: String,
    base: String,
}

impl Client {
    pub fn new(token: &str) -> Self {
        Self { token: token.to_string(), base: api_base().to_string() }
    }

    async fn call(&self, method: Method, path: &str, query: &[(&str, String)], body: Option<&Value>) -> Result<Envelope, Error> {
        let mut req = HTTP.request(method, format!("{}{path}", self.base)).bearer_auth(&self.token);
        if !query.is_empty() {
            req = req.query(query);
        }
        if let Some(b) = body {
            req = req.json(b);
        }
        let mut resp = req.send().await.map_err(|e| Error(format!("cloudflarex: 请求失败: {e}")))?;
        let status = resp.status().as_u16();
        let mut buf = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| Error(format!("cloudflarex: 读取响应失败: {e}")))? {
            if buf.len() + chunk.len() > MAX_BODY {
                return Err(Error("cloudflarex: 响应过大".into()));
            }
            buf.extend_from_slice(&chunk);
        }
        let env: Envelope = serde_json::from_slice(&buf).map_err(|_| {
            let text = String::from_utf8_lossy(&buf);
            let short: String = text.chars().take(200).collect();
            Error(format!("cloudflarex: 解析响应失败 (HTTP {status}): {short}"))
        })?;
        if !env.success {
            return Err(Error(format!("cloudflarex: API 错误: {}", format_errors(&env.errors))));
        }
        Ok(env)
    }

    async fn result<T: DeserializeOwned>(&self, method: Method, path: &str, body: Option<&Value>, what: &str) -> Result<T, Error> {
        let env = self.call(method, path, &[], body).await?;
        serde_json::from_value(env.result).map_err(|e| Error(format!("cloudflarex: 解析{what}失败: {e}")))
    }

    /// 逐页取列表，直到最后一页（或 100 页）。
    async fn list_all<T: DeserializeOwned>(&self, path: &str, per_page: u32, filters: &[(&str, String)], what: &str) -> Result<Vec<T>, Error> {
        let mut all = Vec::new();
        for page in 1..=MAX_PAGES {
            let mut query: Vec<(&str, String)> = filters.to_vec();
            query.push(("per_page", per_page.to_string()));
            query.push(("page", page.to_string()));
            let env = self.call(Method::GET, path, &query, None).await?;
            let items: Vec<T> = serde_json::from_value(env.result).map_err(|e| Error(format!("cloudflarex: 解析 {what} 失败: {e}")))?;
            all.extend(items);
            match env.result_info {
                Some(info) if page < info.total_pages => {}
                _ => break,
            }
        }
        Ok(all)
    }

    pub async fn verify_token(&self) -> Result<(), Error> {
        self.call(Method::GET, "/user/tokens/verify", &[], None).await.map(|_| ())
    }

    pub async fn list_zones(&self) -> Result<Vec<Zone>, Error> {
        self.list_all("/zones", 50, &[], "zones").await
    }

    /// `kind`、`name` 为空表示不按它过滤。
    pub async fn list_dns_records(&self, zone_id: &str, kind: &str, name: &str) -> Result<Vec<DnsRecord>, Error> {
        let mut filters = Vec::new();
        if !kind.is_empty() {
            filters.push(("type", kind.to_string()));
        }
        if !name.is_empty() {
            filters.push(("name", name.to_string()));
        }
        self.list_all(&format!("/zones/{zone_id}/dns_records"), 100, &filters, "dns_records").await
    }

    pub async fn get_dns_record(&self, zone_id: &str, record_id: &str) -> Result<DnsRecord, Error> {
        self.result(Method::GET, &format!("/zones/{zone_id}/dns_records/{record_id}"), None, "记录").await
    }

    pub async fn create_dns_record(&self, zone_id: &str, record: &DnsRecord) -> Result<DnsRecord, Error> {
        let body = serde_json::to_value(record).map_err(|e| Error(e.to_string()))?;
        self.result(Method::POST, &format!("/zones/{zone_id}/dns_records"), Some(&body), "创建结果").await
    }

    /// 用 PATCH：请求里没有的字段（如控制台里写的备注）保持不变。
    pub async fn update_dns_record(&self, zone_id: &str, record_id: &str, record: &DnsRecord) -> Result<DnsRecord, Error> {
        let mut body = serde_json::to_value(record).map_err(|e| Error(e.to_string()))?;
        if let Value::Object(m) = &mut body {
            m.remove("id");
        }
        self.result(Method::PATCH, &format!("/zones/{zone_id}/dns_records/{record_id}"), Some(&body), "更新结果").await
    }

    pub async fn delete_dns_record(&self, zone_id: &str, record_id: &str) -> Result<(), Error> {
        self.call(Method::DELETE, &format!("/zones/{zone_id}/dns_records/{record_id}"), &[], None).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_and_ids() {
        assert_eq!(format_errors(&[]), "未知错误");
        let errs = [ApiError { code: 1000, message: "bad".into() }, ApiError { code: 9109, message: "denied".into() }];
        assert_eq!(format_errors(&errs), "[1000] bad; [9109] denied");
        assert!(valid_id("023e105f4ecef8ad9ca31a8372d0c353"));
        assert!(!valid_id("../x"));
        assert!(!valid_id("a?b"));
        assert!(!valid_id(""));
    }

    #[test]
    fn record_json_shape() {
        let r: DnsRecord =
            serde_json::from_str(r#"{"id":"r1","type":"A","name":"a.example.com","content":"1.2.3.4","ttl":1,"proxied":false,"comment":null,"zone_id":"z"}"#)
                .unwrap();
        assert_eq!(r.comment, None);
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v, serde_json::json!({"id":"r1","type":"A","name":"a.example.com","content":"1.2.3.4","ttl":1,"proxied":false}));
    }
}
