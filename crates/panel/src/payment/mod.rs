//! Stripe 支付：结账、回调开通/续费、订阅状态同步。
//!
//! 线上用 Stripe live 模式，收的是真钱：回调处理必须幂等（重投、并发投递只生效一次），
//! 出错时整体回滚、让 Stripe 重投，不能出现扣了款却没开通、或开通两次的情况。

pub mod model;
pub mod stripe;
pub mod sync;
pub mod webhook;

use chrono::{DateTime, TimeDelta, Utc};
use sqlx::PgExecutor;

use crate::http::auth::random_hex;
use crate::model::{User, settings};
use crate::state::AppState;

/// 设为 "true" 时商店只接受已有用户续费，不卖给新用户。
pub const SETTING_RENEWAL_ONLY: &str = "shop_renewal_only";
/// 商店对外地址，Stripe 付款后跳回这里。
pub const SETTING_BASE_URL: &str = "shop_base_url";

/// 一次最多买几份。
pub const MAX_QUANTITY: i64 = 99;

/// 第一个非空的设置项。
async fn first_setting(db: impl PgExecutor<'_> + Copy, keys: &[&str]) -> sqlx::Result<Option<String>> {
    for k in keys {
        if let Some(v) = settings::get(db, k).await?.filter(|v| !v.is_empty()) {
            return Ok(Some(v));
        }
    }
    Ok(None)
}

/// Stripe 只用正式环境（live）的密钥。
pub const SETTING_SECRET_KEY: &str = "stripe_live_secret_key";
pub const SETTING_WEBHOOK_SECRET: &str = "stripe_live_webhook_secret";

pub async fn secret_key(state: &AppState) -> sqlx::Result<Option<String>> {
    first_setting(&state.db, &[SETTING_SECRET_KEY]).await
}

/// 回调验签用的密钥。
pub async fn webhook_secret(state: &AppState) -> sqlx::Result<Option<String>> {
    first_setting(&state.db, &[SETTING_WEBHOOK_SECRET]).await
}

pub async fn renewal_only(db: impl PgExecutor<'_>) -> sqlx::Result<bool> {
    Ok(settings::get_or_empty(db, SETTING_RENEWAL_ONLY).await? == "true")
}

/// 一笔订单实际发放的流量和天数：买多份等于连续买多次，流量和有效期按份数累计。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grant {
    pub traffic_limit: i64,
    pub duration_days: i64,
}

/// 与 Go 的 `scalePlanForQuantity` 相同，连天数上限（按纳秒计不溢出）也一样。
pub fn scale_plan(traffic_limit: i64, duration_days: i64, quantity: i64) -> Result<Grant, String> {
    if !(1..=MAX_QUANTITY).contains(&quantity) {
        return Err(format!("quantity must be between 1 and {MAX_QUANTITY}"));
    }
    let traffic_limit = if traffic_limit > 0 {
        traffic_limit.checked_mul(quantity).ok_or_else(|| format!("traffic limit is too large for quantity {quantity}"))?
    } else {
        traffic_limit
    };
    const MAX_DAYS: i64 = i64::MAX / (24 * 3600 * 1_000_000_000);
    let duration_days = if duration_days > 0 {
        if duration_days > MAX_DAYS / quantity {
            return Err(format!("duration is too large for quantity {quantity}"));
        }
        duration_days * quantity
    } else {
        duration_days
    };
    Ok(Grant { traffic_limit, duration_days })
}

/// 续费后的到期时间和流量周期起点：没过期的接着旧到期时间算，已过期或不限期的从现在算。
/// 天数为 0 的套餐（商店里显示“永久”）续完不限期。
pub fn renewal_times(current_expire: Option<DateTime<Utc>>, days: i64, now: DateTime<Utc>) -> (Option<DateTime<Utc>>, DateTime<Utc>) {
    let anchor = current_expire.filter(|e| *e > now).unwrap_or(now);
    (expire_after(anchor, days), anchor)
}

/// 新用户的到期时间；天数为 0 时不限期。
pub fn expire_after(start: DateTime<Utc>, days: i64) -> Option<DateTime<Utc>> {
    // scale_plan 已把天数限制在不会溢出的范围内
    (days > 0).then(|| TimeDelta::try_days(days).and_then(|d| start.checked_add_signed(d)).unwrap_or(DateTime::<Utc>::MAX_UTC))
}

/// 最基本的邮箱格式检查：有 @ 且两边非空，长度不超过 254。
pub fn is_valid_email(email: &str) -> bool {
    email.len() <= 254 && email.rfind('@').is_some_and(|at| at > 0 && at < email.len() - 1)
}

/// 占位邮箱的域名：`.local` 不会真的收发邮件。
const PLACEHOLDER_DOMAIN: &str = "@noreply.local";

/// 传给 Stripe 付款页的邮箱。Stripe 没拿到邮箱就会让用户填，传了就不再问。
/// 用户存过真实邮箱用它；否则用 `<用户名>@noreply.local`，在 Stripe 后台看邮箱就知道是哪个用户付的款。
/// 新购时 `user` 为空，`username` 是下单时定好的新用户名（[`new_username`]），付款后按它开户。
pub fn checkout_email(user: Option<&User>, username: &str) -> String {
    if let Some(email) = user.map(|u| u.email.trim()).filter(|e| is_valid_email(e) && placeholder_username(e).is_none()) {
        return email.to_string();
    }
    let mut local = email_local_part(username);
    if local.is_empty() {
        local = user.map(|u| email_local_part(&u.id)).unwrap_or_default();
    }
    if local.is_empty() {
        local = new_username();
    }
    format!("{local}{PLACEHOLDER_DOMAIN}")
}

/// 占位邮箱里的用户名；不是占位邮箱时为空。
pub fn placeholder_username(email: &str) -> Option<&str> {
    let at = email.len().checked_sub(PLACEHOLDER_DOMAIN.len())?;
    let (local, domain) = (email.get(..at)?, email.get(at..)?);
    (domain.eq_ignore_ascii_case(PLACEHOLDER_DOMAIN) && !local.is_empty()).then_some(local)
}

/// 用户名转成邮箱 @ 前面能用的字符：字母、数字和 `._-`，其他字符变成 `-`，最长 48 个字符。
fn email_local_part(value: &str) -> String {
    let mut b = String::new();
    for c in value.trim().chars() {
        if b.len() >= 48 {
            break;
        }
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            b.push(c);
        } else if !b.is_empty() && !b.ends_with('-') {
            b.push('-');
        }
    }
    b.trim_matches(['.', '-', '_']).to_string()
}

/// Stripe 结账页最长 24 小时后过期；再多等 1 小时（回调可能晚到），还没付款的订单标成过期。
pub const CHECKOUT_EXPIRY: TimeDelta = TimeDelta::hours(25);

/// 把结账页已过期、一直没付款的订单标成过期。过期后若 Stripe 仍确认到账（延迟到账的支付方式），回调照常开通。
pub async fn expire_stale_orders(db: impl PgExecutor<'_>) -> sqlx::Result<u64> {
    // created_at 是 RFC 3339 文本，按字符串比较即可（小数位数不同只影响亚秒）
    let cutoff = crate::time::format(Utc::now() - CHECKOUT_EXPIRY);
    let n = sqlx::query("UPDATE orders SET status = 'expired' WHERE status = 'pending' AND COALESCE(created_at, '') < $1")
        .bind(cutoff)
        .execute(db)
        .await?
        .rows_affected();
    Ok(n)
}

/// 商店新开的用户：用户名随机生成，不向用户要任何信息。
pub fn new_username() -> String {
    format!("user-{}", random_hex(4))
}

/// 用户可能粘贴整条订阅链接（`.../sub/<令牌>` 或 `.../user/<令牌>`），从中取出令牌；纯令牌原样返回。
pub fn extract_sub_token(raw: &str) -> String {
    let mut v = raw.trim();
    if let Some(i) = v.find(['?', '#']) {
        v = &v[..i];
    }
    v = v.trim_end_matches('/');
    for marker in ["/sub/", "/user/"] {
        if let Some(i) = v.rfind(marker) {
            v = &v[i + marker.len()..];
            if let Some(j) = v.find('/') {
                v = &v[..j];
            }
            break;
        }
    }
    v.to_string()
}

/// 后台显示密钥时打码：只露出前缀（看得出是哪类密钥）和末 4 位。
pub fn mask_secret(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    let n = s.len();
    match (s.get(..8), s.get(n.saturating_sub(4)..)) {
        (Some(head), Some(tail)) if n > 16 => format!("{head}{MASK}{tail}"),
        _ => MASK.to_string(),
    }
}

/// 打码标记。真实的 Stripe 密钥里不会有 `*`，保存时带它的值视为“未修改”。
pub const MASK: &str = "****";

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> DateTime<Utc> {
        crate::time::parse(s).unwrap()
    }

    #[test]
    fn renewal_keeps_unexpired_anchor_and_restarts_expired() {
        let now = t("2026-07-26T12:00:00Z");
        // 未过期：接着旧到期时间算
        let (exp, anchor) = renewal_times(Some(t("2026-08-01T12:00:00Z")), 60, now);
        assert_eq!(anchor, t("2026-08-01T12:00:00Z"));
        assert_eq!(exp, Some(t("2026-09-30T12:00:00Z")));
        // 已过期：从现在算
        let (exp, anchor) = renewal_times(Some(t("2026-07-25T12:00:00Z")), 30, now);
        assert_eq!(anchor, now);
        assert_eq!(exp, Some(t("2026-08-25T12:00:00Z")));
        // 不限期账户买了有期限的套餐：从现在开始算
        let (exp, anchor) = renewal_times(None, 30, now);
        assert_eq!((exp, anchor), (Some(t("2026-08-25T12:00:00Z")), now));
        // “永久”套餐
        assert_eq!(renewal_times(Some(t("2026-08-01T12:00:00Z")), 0, now), (None, t("2026-08-01T12:00:00Z")));
        assert_eq!(expire_after(now, 0), None);
    }

    #[test]
    fn scale_plan_like_go() {
        assert_eq!(scale_plan(100 * 1024, 30, 3), Ok(Grant { traffic_limit: 300 * 1024, duration_days: 90 }));
        assert_eq!(scale_plan(0, 0, 5), Ok(Grant { traffic_limit: 0, duration_days: 0 }));
        assert_eq!(scale_plan(1, 1, 0).unwrap_err(), "quantity must be between 1 and 99");
        assert!(scale_plan(1, 1, 100).is_err());
        assert_eq!(scale_plan(i64::MAX / 2, 1, 3).unwrap_err(), "traffic limit is too large for quantity 3");
        assert_eq!(scale_plan(1, 106_751, 2).unwrap_err(), "duration is too large for quantity 2");
        assert!(scale_plan(1, 106_751, 1).is_ok());
    }

    #[test]
    fn emails_and_usernames() {
        assert!(is_valid_email("a@b"));
        assert!(!is_valid_email("@b"));
        assert!(!is_valid_email("a@"));
        assert!(!is_valid_email("ab"));
        assert!(!is_valid_email(&format!("{}@b.c", "a".repeat(260))));
        let name = new_username();
        assert!(name.starts_with("user-") && name.len() == 13, "{name}");

        // 新购：用下单时定好的用户名
        assert_eq!(checkout_email(None, "user-1a2b3c4d"), "user-1a2b3c4d@noreply.local");
        // 续费：存过真实邮箱用它，否则用用户名
        let mut u = User { id: "42".into(), username: "alice".into(), email: " real@example.com ".into(), ..Default::default() };
        assert_eq!(checkout_email(Some(&u), &u.username), "real@example.com");
        u.email = "user-abc@NoReply.local".into();
        assert_eq!(checkout_email(Some(&u), &u.username), "alice@noreply.local");
        u.username = "tg:society jiebanren!".into();
        assert_eq!(checkout_email(Some(&u), &u.username), "tg-society-jiebanren@noreply.local");
        u.username = "张三".into();
        assert_eq!(checkout_email(Some(&u), &u.username), "42@noreply.local");

        assert_eq!(placeholder_username("user-1a2b@NOREPLY.local"), Some("user-1a2b"));
        assert_eq!(placeholder_username("@noreply.local"), None);
        assert_eq!(placeholder_username("a@example.com"), None);
        assert_eq!(placeholder_username(""), None);
    }

    #[test]
    fn sub_token_from_link() {
        assert_eq!(extract_sub_token("  abc123 "), "abc123");
        assert_eq!(extract_sub_token("https://x.com/sub/abc123?flag=1"), "abc123");
        assert_eq!(extract_sub_token("https://x.com/user/abc123/"), "abc123");
        assert_eq!(extract_sub_token("https://x.com/sub/abc123/extra#frag"), "abc123");
        assert_eq!(extract_sub_token(""), "");
    }

    #[test]
    fn masking() {
        assert_eq!(mask_secret(""), "");
        assert_eq!(mask_secret("short"), "****");
        assert_eq!(mask_secret("sk_live_0123456789abcdef"), "sk_live_****cdef");
        assert!(mask_secret("sk_live_0123456789abcdef").contains(MASK));
    }
}
