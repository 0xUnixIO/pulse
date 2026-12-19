//! Stripe HTTP 接口（表单编码）和回调验签。只用到结账、价格列表、查订阅三个接口，不引入 SDK。

use std::sync::{LazyLock, OnceLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use serde::Serialize;
use serde_json::Value;
use sha2::Sha256;

const DEFAULT_API_BASE: &str = "https://api.stripe.com";
/// 与 Go 用的 stripe-go v83 固定的 API 版本相同，返回的对象结构一致。
const API_VERSION: &str = "2025-10-29.clover";
/// 回调签名时间戳最多早于现在多久，与 stripe-go 的 `DefaultTolerance` 相同（只限过去，不限将来）。
pub const SIGNATURE_TOLERANCE: Duration = Duration::from_secs(300);
/// 价格列表最多翻几页（每页 100 条）。
const MAX_PRICE_PAGES: usize = 10;

static API_BASE: OnceLock<String> = OnceLock::new();

/// 把 Stripe 接口地址换成别的（测试里指向本地假服务）。进程内只生效第一次。
pub fn set_api_base(url: impl Into<String>) {
    let _ = API_BASE.set(url.into());
}

fn api_base() -> &'static str {
    API_BASE.get().map_or(DEFAULT_API_BASE, String::as_str)
}

fn http() -> &'static reqwest::Client {
    static CLIENT: LazyLock<reqwest::Client> =
        LazyLock::new(|| reqwest::Client::builder().connect_timeout(Duration::from_secs(10)).timeout(Duration::from_secs(30)).build().unwrap_or_default());
    &CLIENT
}

/// Stripe 调用失败。消息里不含密钥（密钥只在请求头里）。
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct StripeError(String);

pub struct Stripe {
    key: String,
}

/// 创建 Checkout 的参数。
pub struct CheckoutParams<'a> {
    pub subscription: bool,
    pub price_id: &'a str,
    pub quantity: i64,
    /// 预填的邮箱，付款页就不再让用户填（见 [`super::checkout_email`]）。
    pub email: &'a str,
    pub order_id: &'a str,
    pub plan_id: &'a str,
    /// 续费时是已有用户的 id，新购为空。
    pub user_id: &'a str,
    /// 续费时是已有用户名，新购是付款后要开的用户名；写进 metadata，Stripe 后台能直接看到。
    pub username: &'a str,
    pub success_url: &'a str,
    pub cancel_url: &'a str,
}

pub struct CheckoutSession {
    pub id: String,
    pub url: String,
}

/// 后台选价格用。字段与 Go 的 `StripePrice` 相同。
#[derive(Debug, Serialize, PartialEq)]
pub struct Price {
    pub id: String,
    pub nickname: String,
    /// 最小货币单位（如分）。
    pub unit_amount: i64,
    pub currency: String,
    /// true 为订阅价，false 为一次性。
    pub recurring: bool,
    pub product_name: String,
}

#[derive(Debug, PartialEq)]
pub struct Subscription {
    pub status: String,
    /// 当前账期结束时间（Unix 秒）。新 API 版本在每个 item 上，取最晚的；旧版本在订阅上。
    pub current_period_end: Option<i64>,
}

impl Stripe {
    pub fn new(secret_key: String) -> Self {
        Self { key: secret_key }
    }

    async fn send(&self, req: reqwest::RequestBuilder) -> Result<Value, StripeError> {
        let resp = req
            .bearer_auth(&self.key)
            .header("Stripe-Version", API_VERSION)
            .send()
            .await
            .map_err(|e| StripeError(format!("request failed: {}", e.without_url())))?;
        let status = resp.status();
        let body: Value = resp.json().await.map_err(|e| StripeError(format!("bad response ({status}): {}", e.without_url())))?;
        if !status.is_success() {
            let msg = body["error"]["message"].as_str().unwrap_or("unknown error");
            return Err(StripeError(format!("{msg} (HTTP {})", status.as_u16())));
        }
        Ok(body)
    }

    /// 建 Checkout。用订单 id 作幂等键：同一订单重试不会在 Stripe 那边建出两个会话。
    pub async fn create_checkout_session(&self, p: &CheckoutParams<'_>) -> Result<CheckoutSession, StripeError> {
        let mut form: Vec<(&str, String)> = vec![
            ("mode", if p.subscription { "subscription" } else { "payment" }.into()),
            ("success_url", p.success_url.into()),
            ("cancel_url", p.cancel_url.into()),
            ("line_items[0][price]", p.price_id.into()),
            ("line_items[0][quantity]", p.quantity.to_string()),
            ("metadata[order_id]", p.order_id.into()),
            ("metadata[plan_id]", p.plan_id.into()),
            ("metadata[quantity]", p.quantity.to_string()),
            ("metadata[username]", p.username.into()),
        ];
        form.push(("customer_email", p.email.into()));
        if !p.user_id.is_empty() {
            form.push(("metadata[user_id]", p.user_id.into()));
        }
        let req = http().post(format!("{}/v1/checkout/sessions", api_base())).header("Idempotency-Key", format!("checkout-{}", p.order_id)).form(&form);
        let v = self.send(req).await.map_err(|e| StripeError(format!("create checkout session: {e}")))?;
        match (v["id"].as_str(), v["url"].as_str()) {
            (Some(id), Some(url)) if !id.is_empty() && !url.is_empty() => Ok(CheckoutSession { id: id.into(), url: url.into() }),
            _ => Err(StripeError("create checkout session: response has no id or url".into())),
        }
    }

    /// 账号下所有启用的价格（自动翻页）。
    pub async fn list_prices(&self) -> Result<Vec<Price>, StripeError> {
        let mut out = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..MAX_PRICE_PAGES {
            let mut query = vec![("active", "true".to_string()), ("limit", "100".into()), ("expand[]", "data.product".into())];
            if let Some(a) = &after {
                query.push(("starting_after", a.clone()));
            }
            let v = self.send(http().get(format!("{}/v1/prices", api_base())).query(&query)).await.map_err(|e| StripeError(format!("list prices: {e}")))?;
            let data = v["data"].as_array().cloned().unwrap_or_default();
            for p in &data {
                out.push(Price {
                    id: p["id"].as_str().unwrap_or("").into(),
                    nickname: p["nickname"].as_str().unwrap_or("").into(),
                    unit_amount: p["unit_amount"].as_i64().unwrap_or(0),
                    currency: p["currency"].as_str().unwrap_or("").into(),
                    recurring: p["recurring"].is_object(),
                    product_name: p["product"]["name"].as_str().unwrap_or("").into(),
                });
            }
            after = data.last().and_then(|p| p["id"].as_str()).map(String::from);
            if v["has_more"].as_bool() != Some(true) || after.is_none() {
                break;
            }
        }
        Ok(out)
    }

    pub async fn get_subscription(&self, id: &str) -> Result<Subscription, StripeError> {
        // id 来自库里（Stripe 给的 sub_xxx），仍做检查，免得拼出别的路径
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(StripeError(format!("invalid subscription id {id:?}")));
        }
        let v = self.send(http().get(format!("{}/v1/subscriptions/{id}", api_base()))).await?;
        let items_end = v["items"]["data"].as_array().into_iter().flatten().filter_map(|i| i["current_period_end"].as_i64()).max();
        Ok(Subscription {
            status: v["status"].as_str().unwrap_or("").into(),
            current_period_end: items_end.or_else(|| v["current_period_end"].as_i64()).filter(|t| *t > 0),
        })
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum SignatureError {
    #[error("webhook has no Stripe-Signature header")]
    NotSigned,
    #[error("webhook has invalid Stripe-Signature header")]
    InvalidHeader,
    #[error("timestamp wasn't within tolerance")]
    TooOld,
    #[error("webhook had no valid signature")]
    NoValidSignature,
    #[error("webhook body is not a Stripe event")]
    NotEvent,
}

/// 按 Stripe 的规范验签：`Stripe-Signature: t=<秒>,v1=<hex>[,v1=...]`，
/// 签名是以回调密钥为 key 对 `"{t}.{body}"` 做的 HMAC-SHA256；有任一 v1 对上即可（换密钥期间会带多个）。
/// 解析规则与 stripe-go 相同：每段必须是一个 `k=v`，认不出的键和不是 hex 的 v1 忽略，没有 t 视为过期。
pub fn verify_signature(payload: &[u8], header: &str, secret: &str, now: DateTime<Utc>) -> Result<(), SignatureError> {
    if header.is_empty() {
        return Err(SignatureError::NotSigned);
    }
    let mut timestamp: i64 = 0;
    let mut signatures = Vec::new();
    for pair in header.split(',') {
        let mut parts = pair.split('=');
        let (Some(k), Some(v), None) = (parts.next(), parts.next(), parts.next()) else {
            return Err(SignatureError::InvalidHeader);
        };
        match k {
            "t" => timestamp = v.parse().map_err(|_| SignatureError::InvalidHeader)?,
            "v1" => {
                if let Ok(sig) = hex::decode(v) {
                    signatures.push(sig);
                }
            }
            _ => {}
        }
    }
    if signatures.is_empty() {
        return Err(SignatureError::NoValidSignature);
    }
    let age_ms = i128::from(now.timestamp_millis()) - i128::from(timestamp) * 1000;
    if age_ms > SIGNATURE_TOLERANCE.as_millis() as i128 {
        return Err(SignatureError::TooOld);
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_err(|_| SignatureError::NoValidSignature)?;
    mac.update(timestamp.to_string().as_bytes());
    mac.update(b".");
    mac.update(payload);
    // verify_slice 是常量时间比较
    if signatures.iter().any(|sig| mac.clone().verify_slice(sig).is_ok()) { Ok(()) } else { Err(SignatureError::NoValidSignature) }
}

/// 验签后解析事件；载荷必须是 `"object": "event"`。
pub fn construct_event(payload: &[u8], header: &str, secret: &str, now: DateTime<Utc>) -> Result<Value, SignatureError> {
    verify_signature(payload, header, secret, now)?;
    let event: Value = serde_json::from_slice(payload).map_err(|_| SignatureError::NotEvent)?;
    if event["object"].as_str() != Some("event") {
        return Err(SignatureError::NotEvent);
    }
    Ok(event)
}

/// 生成签名头（测试和本地调试用）。
pub fn sign(payload: &[u8], secret: &str, timestamp: i64) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC 接受任意长度的 key");
    mac.update(format!("{timestamp}.").as_bytes());
    mac.update(payload);
    format!("t={timestamp},v1={}", hex::encode(mac.finalize().into_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "whsec_test";
    const BODY: &[u8] = br#"{"id":"evt_1","object":"event","type":"x"}"#;

    fn at(secs: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(secs, 0).unwrap()
    }

    #[test]
    fn signature_rules_match_stripe_go() {
        let now = 1_800_000_000;
        let good = sign(BODY, SECRET, now);
        assert_eq!(verify_signature(BODY, &good, SECRET, at(now)), Ok(()));
        assert!(construct_event(BODY, &good, SECRET, at(now)).is_ok());
        // 篡改载荷、错误密钥
        assert_eq!(verify_signature(b"{}", &good, SECRET, at(now)), Err(SignatureError::NoValidSignature));
        assert_eq!(verify_signature(BODY, &good, "whsec_other", at(now)), Err(SignatureError::NoValidSignature));
        // 时间：刚好 300 秒还行，再晚就过期；将来的时间不拒绝（与 stripe-go 相同）
        assert_eq!(verify_signature(BODY, &good, SECRET, at(now + 300)), Ok(()));
        assert_eq!(verify_signature(BODY, &good, SECRET, at(now + 301)), Err(SignatureError::TooOld));
        assert_eq!(verify_signature(BODY, &good, SECRET, at(now - 3600)), Ok(()));
        // 头格式
        assert_eq!(verify_signature(BODY, "", SECRET, at(now)), Err(SignatureError::NotSigned));
        assert_eq!(verify_signature(BODY, "garbage", SECRET, at(now)), Err(SignatureError::InvalidHeader));
        assert_eq!(verify_signature(BODY, &format!("{good}=x"), SECRET, at(now)), Err(SignatureError::InvalidHeader));
        assert_eq!(verify_signature(BODY, "t=abc,v1=00", SECRET, at(now)), Err(SignatureError::InvalidHeader));
        assert_eq!(verify_signature(BODY, &format!("t={now}"), SECRET, at(now)), Err(SignatureError::NoValidSignature));
        // 没有 t：按 1970 年算，过期
        let sig = good.split_once(",").unwrap().1;
        assert_eq!(verify_signature(BODY, sig, SECRET, at(now)), Err(SignatureError::TooOld));
        // 多个 v1（换密钥期间）、非 hex 的 v1 和未知键忽略
        let multi = format!("t={now},v1=zz,v0=abc,v1={},{}", "00".repeat(32), sig);
        assert_eq!(verify_signature(BODY, &multi, SECRET, at(now)), Ok(()));
        // 签名对但不是事件
        let not_event = br#"{"object":"charge"}"#;
        assert_eq!(construct_event(not_event, &sign(not_event, SECRET, now), SECRET, at(now)).unwrap_err(), SignatureError::NotEvent);
    }
}
