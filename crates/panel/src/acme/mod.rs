//! ACME（RFC 8555）客户端，只做 DNS-01：面板统一给节点申请证书，节点不用开 80 端口，也不用拿 Cloudflare 令牌。
//!
//! 流程：账号（同一把密钥重复注册会拿回已有账号）→ 下单 → 每个授权写 TXT 记录并通知验证 →
//! 轮询到通过 → 用新私钥的签名请求完成订单 → 下载证书链。

pub mod cloudflare;

use std::time::Duration;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use reqwest::header::HeaderMap;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const LETS_ENCRYPT: &str = "https://acme-v02.api.letsencrypt.org/directory";

/// 等待验证、出证书的最长时间。
const POLL_LIMIT: Duration = Duration::from_secs(120);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("ACME 请求失败: {0}")]
    Http(String),
    #[error("ACME 服务端拒绝: {0}")]
    Problem(String),
    #[error("{0}")]
    Other(String),
}

type Result<T> = std::result::Result<T, Error>;

fn http_err(e: reqwest::Error) -> Error {
    Error::Http(e.without_url().to_string())
}

/// 写、删 DNS 验证记录。`present` 返回的句柄交回 `cleanup`。
pub trait Solver: Sync {
    fn present(&self, fqdn: &str, value: &str) -> impl Future<Output = std::result::Result<String, String>> + Send;
    fn cleanup(&self, fqdn: &str, handle: &str) -> impl Future<Output = ()> + Send;
}

/// ACME 账号密钥（ECDSA P-256）。
pub struct AccountKey {
    key: EcdsaKeyPair,
    pkcs8: Vec<u8>,
}

impl AccountKey {
    pub fn generate() -> Result<Self> {
        let doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new()).map_err(|_| Error::Other("生成账号密钥失败".into()))?;
        Self::from_pkcs8(doc.as_ref())
    }

    pub fn from_pkcs8(der: &[u8]) -> Result<Self> {
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, der).map_err(|_| Error::Other("账号密钥无法解析".into()))?;
        Ok(Self { key, pkcs8: der.to_vec() })
    }

    pub fn pkcs8(&self) -> &[u8] {
        &self.pkcs8
    }

    fn jwk(&self) -> Value {
        // 未压缩的公钥点：0x04 ‖ x ‖ y
        let p = self.key.public_key().as_ref();
        json!({ "crv": "P-256", "kty": "EC", "x": B64.encode(&p[1..33]), "y": B64.encode(&p[33..65]) })
    }

    /// RFC 7638 指纹：成员按字典序、无空白。
    fn thumbprint(&self) -> String {
        let j = self.jwk();
        let canonical = format!(r#"{{"crv":"P-256","kty":"EC","x":"{}","y":"{}"}}"#, j["x"].as_str().unwrap_or(""), j["y"].as_str().unwrap_or(""));
        B64.encode(Sha256::digest(canonical.as_bytes()))
    }

    /// JWS（flattened JSON）。没有账号地址时带公钥（注册账号用）；`payload` 为 None 是 POST-as-GET。
    fn sign(&self, url: &str, nonce: &str, kid: Option<&str>, payload: Option<&Value>) -> Result<Value> {
        let mut protected = json!({ "alg": "ES256", "nonce": nonce, "url": url });
        match kid {
            Some(k) => protected["kid"] = json!(k),
            None => protected["jwk"] = self.jwk(),
        }
        let protected = B64.encode(protected.to_string());
        let payload = payload.map(|p| B64.encode(p.to_string())).unwrap_or_default();
        let sig = self.key.sign(&SystemRandom::new(), format!("{protected}.{payload}").as_bytes()).map_err(|_| Error::Other("签名失败".into()))?;
        Ok(json!({ "protected": protected, "payload": payload, "signature": B64.encode(sig.as_ref()) }))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Directory {
    new_nonce: String,
    new_account: String,
    new_order: String,
}

#[derive(Deserialize)]
struct Order {
    status: String,
    #[serde(default)]
    authorizations: Vec<String>,
    finalize: String,
    #[serde(default)]
    certificate: Option<String>,
    #[serde(default)]
    error: Option<Value>,
}

#[derive(Deserialize)]
struct Authorization {
    status: String,
    identifier: Identifier,
    #[serde(default)]
    challenges: Vec<Challenge>,
}

#[derive(Deserialize)]
struct Identifier {
    value: String,
}

#[derive(Deserialize)]
struct Challenge {
    #[serde(rename = "type")]
    kind: String,
    url: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    error: Option<Value>,
}

/// 签发结果。
pub struct Issued {
    pub chain_pem: String,
    pub key_pem: String,
    pub not_after: DateTime<Utc>,
}

pub struct Client {
    http: reqwest::Client,
    dir: Directory,
    key: AccountKey,
    kid: String,
    nonce: Mutex<Option<String>>,
}

impl Client {
    /// 连上 ACME 服务并注册（或取回）账号。
    pub async fn connect(directory: &str, key: AccountKey, contact: Option<&str>, http: reqwest::Client) -> Result<Self> {
        let r = http.get(directory).send().await.map_err(http_err)?;
        let status = r.status();
        let body = r.bytes().await.map_err(http_err)?;
        if !status.is_success() {
            return Err(Error::Http(format!("目录 {directory} 返回 {status}: {}", String::from_utf8_lossy(&body[..body.len().min(200)]))));
        }
        let dir: Directory = serde_json::from_slice(&body).map_err(|e| Error::Other(format!("ACME 目录无法解析: {e}")))?;
        let mut c = Self { http, dir, key, kid: String::new(), nonce: Mutex::new(None) };
        let mut account = json!({ "termsOfServiceAgreed": true });
        if let Some(email) = contact.filter(|e| !e.is_empty()) {
            account["contact"] = json!([format!("mailto:{email}")]);
        }
        let url = c.dir.new_account.clone();
        let (headers, _) = c.post(&url, Some(&account)).await?;
        c.kid = location(&headers)?;
        Ok(c)
    }

    async fn fresh_nonce(&self) -> Result<String> {
        if let Some(n) = self.nonce.lock().take() {
            return Ok(n);
        }
        let r = self.http.head(&self.dir.new_nonce).send().await.map_err(http_err)?;
        replay_nonce(r.headers()).ok_or_else(|| Error::Other("ACME 服务没给 nonce".into()))
    }

    /// 发签名请求；nonce 被拒时换一个重试（最多三次）。
    async fn post(&self, url: &str, payload: Option<&Value>) -> Result<(HeaderMap, bytes::Bytes)> {
        for attempt in 0..3 {
            let nonce = self.fresh_nonce().await?;
            let kid = (!self.kid.is_empty()).then_some(self.kid.as_str());
            let body = self.key.sign(url, &nonce, kid, payload)?;
            let r = self.http.post(url).header("content-type", "application/jose+json").body(body.to_string()).send().await.map_err(http_err)?;
            if let Some(n) = replay_nonce(r.headers()) {
                *self.nonce.lock() = Some(n);
            }
            let status = r.status();
            let headers = r.headers().clone();
            let bytes = r.bytes().await.map_err(http_err)?;
            if status.is_success() {
                return Ok((headers, bytes));
            }
            let problem: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            if attempt < 2 && problem["type"] == "urn:ietf:params:acme:error:badNonce" {
                continue;
            }
            return Err(Error::Problem(describe(&problem, status.as_u16())));
        }
        unreachable!("最后一次一定返回")
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T> {
        let (_, body) = self.post(url, None).await?;
        serde_json::from_slice(&body).map_err(|e| Error::Other(format!("ACME 响应无法解析: {e}")))
    }

    /// 给一个域名申请证书。私钥在这里新生成。
    pub async fn issue<S: Solver>(&self, name: &str, solver: &S) -> Result<Issued> {
        let (headers, body) = self.post(&self.dir.new_order, Some(&json!({ "identifiers": [{ "type": "dns", "value": name }] }))).await?;
        let order_url = location(&headers)?;
        let order: Order = serde_json::from_slice(&body).map_err(|e| Error::Other(format!("订单无法解析: {e}")))?;
        for authz in &order.authorizations {
            self.authorize(authz, solver).await?;
        }

        let (key, csr) = csr_for(name)?;
        self.post(&order.finalize, Some(&json!({ "csr": B64.encode(csr) }))).await?;
        let order = self.poll(&order_url, |o: &Order| matches!(o.status.as_str(), "valid" | "invalid")).await?;
        let Some(cert_url) = order.certificate.filter(|_| order.status == "valid") else {
            return Err(Error::Problem(format!("订单失败: {}", order.error.map(|e| describe(&e, 0)).unwrap_or_default())));
        };
        let (_, chain) = self.post(&cert_url, None).await?;
        let chain_pem = String::from_utf8(chain.to_vec()).map_err(|_| Error::Other("证书不是文本".into()))?;
        let leaf = pulse_link::tls::certs_from_pem(chain_pem.as_bytes(), "证书").map_err(|e| Error::Other(e.to_string()))?;
        let not_after = leaf
            .first()
            .and_then(pulse_link::tls::not_after)
            .and_then(|t| DateTime::from_timestamp(t, 0))
            .ok_or_else(|| Error::Other("证书没有有效期".into()))?;
        Ok(Issued { chain_pem, key_pem: key.serialize_pem(), not_after })
    }

    async fn authorize<S: Solver>(&self, url: &str, solver: &S) -> Result<()> {
        let authz: Authorization = self.get(url).await?;
        if authz.status == "valid" {
            return Ok(());
        }
        let ch = authz.challenges.iter().find(|c| c.kind == "dns-01").ok_or_else(|| Error::Problem("没有 DNS-01 验证方式".into()))?;
        let value = B64.encode(Sha256::digest(format!("{}.{}", ch.token, self.key.thumbprint()).as_bytes()));
        let fqdn = format!("_acme-challenge.{}", authz.identifier.value.trim_start_matches("*."));
        let handle = solver.present(&fqdn, &value).await.map_err(|e| Error::Other(format!("写验证记录 {fqdn}: {e}")))?;
        let r = async {
            self.post(&ch.url, Some(&json!({}))).await?;
            let done = self.poll(url, |a: &Authorization| matches!(a.status.as_str(), "valid" | "invalid")).await?;
            if done.status == "valid" {
                return Ok(());
            }
            let why = done.challenges.iter().find_map(|c| c.error.as_ref()).map(|e| describe(e, 0)).unwrap_or_else(|| "未通过".into());
            Err(Error::Problem(format!("{} 验证失败: {why}", authz.identifier.value)))
        }
        .await;
        solver.cleanup(&fqdn, &handle).await;
        r
    }

    async fn poll<T: serde::de::DeserializeOwned>(&self, url: &str, done: impl Fn(&T) -> bool) -> Result<T> {
        let start = std::time::Instant::now();
        let mut wait = Duration::from_millis(500);
        loop {
            let v: T = self.get(url).await?;
            if done(&v) {
                return Ok(v);
            }
            if start.elapsed() > POLL_LIMIT {
                return Err(Error::Other(format!("等了 {} 秒仍未完成", POLL_LIMIT.as_secs())));
            }
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(Duration::from_secs(5));
        }
    }
}

fn replay_nonce(h: &HeaderMap) -> Option<String> {
    h.get("replay-nonce").and_then(|v| v.to_str().ok()).map(str::to_string)
}

fn location(h: &HeaderMap) -> Result<String> {
    h.get("location").and_then(|v| v.to_str().ok()).map(str::to_string).ok_or_else(|| Error::Other("ACME 响应缺 Location".into()))
}

fn describe(problem: &Value, status: u16) -> String {
    let detail = problem["detail"].as_str().unwrap_or("");
    let kind = problem["type"].as_str().unwrap_or("").trim_start_matches("urn:ietf:params:acme:error:");
    match (kind, detail, status) {
        ("", "", 0) => "未知错误".into(),
        ("", "", s) => format!("HTTP {s}"),
        (k, d, _) => format!("{k}: {d}"),
    }
}

/// 证书请求：新私钥，域名只放在 SAN 和 CN 里。rcgen 缺省的主题名是 "rcgen self signed cert"，
/// Let's Encrypt 会以"域名含非法字符"拒绝（Pebble 不查），所以必须换掉。
fn csr_for(name: &str) -> Result<(rcgen::KeyPair, Vec<u8>)> {
    let key = rcgen::KeyPair::generate().map_err(|e| Error::Other(e.to_string()))?;
    let mut params = rcgen::CertificateParams::new(vec![name.to_string()]).map_err(|e| Error::Other(e.to_string()))?;
    params.distinguished_name = rcgen::DistinguishedName::new();
    params.distinguished_name.push(rcgen::DnType::CommonName, name);
    let csr = params.serialize_request(&key).map_err(|e| Error::Other(e.to_string()))?;
    Ok((key, csr.der().to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csr_names_only_the_domain() {
        let (_, der) = csr_for("a.example.com").unwrap();
        let has = |needle: &[u8]| der.windows(needle.len()).any(|w| w == needle);
        assert!(!has(b"rcgen"), "不能带 rcgen 缺省主题名");
        assert!(has(b"a.example.com"));
    }

    #[test]
    fn jws_verifies_with_the_published_key() {
        let k = AccountKey::generate().unwrap();
        let jws = k.sign("https://ca.test/new-order", "n1", Some("https://ca.test/acct/1"), Some(&json!({"a": 1}))).unwrap();
        let signed = format!("{}.{}", jws["protected"].as_str().unwrap(), jws["payload"].as_str().unwrap());
        let sig = B64.decode(jws["signature"].as_str().unwrap()).unwrap();
        assert_eq!(sig.len(), 64, "ES256 签名是定长 r‖s");
        let pubkey = aws_lc_rs::signature::UnparsedPublicKey::new(&aws_lc_rs::signature::ECDSA_P256_SHA256_FIXED, k.key.public_key().as_ref());
        pubkey.verify(signed.as_bytes(), &sig).unwrap();
        let protected: Value = serde_json::from_slice(&B64.decode(jws["protected"].as_str().unwrap()).unwrap()).unwrap();
        assert_eq!(protected["kid"], "https://ca.test/acct/1");
        assert!(protected.get("jwk").is_none());
        // POST-as-GET 的载荷是空串
        assert_eq!(k.sign("u", "n", None, None).unwrap()["payload"], "");
        // 重新载入的密钥指纹不变
        assert_eq!(AccountKey::from_pkcs8(k.pkcs8()).unwrap().thumbprint(), k.thumbprint());
    }

    #[test]
    fn jwk_coordinates_are_32_bytes() {
        let k = AccountKey::generate().unwrap();
        let j = k.jwk();
        assert_eq!(B64.decode(j["x"].as_str().unwrap()).unwrap().len(), 32);
        assert_eq!(B64.decode(j["y"].as_str().unwrap()).unwrap().len(), 32);
    }
}
