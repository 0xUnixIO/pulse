//! 订阅：用户可用的每条接入地址生成一条分享链接，整体 base64。
//! 名称、排序、编号与 Go 面板逐字相同，客户端里的节点名不会变。

use std::collections::HashMap;

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::model::inbound::{PROTOCOL_ANYTLS, PROTOCOL_NYX, PROTOCOL_SHADOWSOCKS, PROTOCOL_TSUBASA};
use crate::model::{Host, Inbound, User};

/// 一条可用线路：入站、接入地址。
pub struct Entry<'a> {
    pub inbound: &'a Inbound,
    pub host: &'a Host,
}

/// 按 Go 的规则生成全部链接。`entries` 的顺序要与 Go 相同：授权按 id，同一入站的地址按 id。
pub fn links(user: &User, mut entries: Vec<Entry<'_>>) -> Vec<String> {
    entries.sort_by(|a, b| {
        let (a, b) = (a.host, b.host);
        (&a.country, &a.region, &a.network, &a.entry).cmp(&(&b.country, &b.region, &b.network, &b.entry))
    });
    let mut counts: HashMap<String, usize> = HashMap::new();
    for e in &entries {
        if let Some(k) = name_key(e.host) {
            *counts.entry(k).or_default() += 1;
        }
    }
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::new();
    for e in &entries {
        let num = match name_key(e.host) {
            Some(k) if counts[&k] > 1 => {
                let n = seen.entry(k).or_default();
                *n += 1;
                *n
            }
            _ => 0,
        };
        let name = display_name(e.inbound, e.host, num);
        let link = match e.inbound.protocol.as_str() {
            PROTOCOL_ANYTLS => anytls_link(e.host, &user.secret, &name),
            PROTOCOL_NYX => nyx_link(e.host, &user.secret, &name),
            PROTOCOL_SHADOWSOCKS => ss_link(e.inbound, e.host, &user.secret, &name),
            PROTOCOL_TSUBASA => tsubasa_link(e.inbound, e.host, &user.secret, &name),
            _ => None,
        };
        out.extend(link);
    }
    out
}

fn name_key(h: &Host) -> Option<String> {
    if h.country.is_empty() && h.region.is_empty() && h.network.is_empty() && h.entry.is_empty() {
        return None;
    }
    Some(format!("{}|{}|{}|{}", h.country, h.region, h.network, h.entry))
}

/// 去掉名称末尾已有的 “[2x]” 倍率标注。
fn strip_rate(name: &str) -> String {
    let t = name.trim_end();
    if let Some(open) = t.rfind('[') {
        let inner = &t[open + 1..];
        if let Some(num) = inner.strip_suffix("x]") {
            let mut dots = 0;
            let valid = !num.is_empty()
                && num.chars().next().is_some_and(|c| c.is_ascii_digit())
                && num.chars().all(|c| {
                    if c == '.' {
                        dots += 1;
                    }
                    c.is_ascii_digit() || c == '.'
                })
                && dots <= 1;
            if valid {
                return t[..open].trim().to_string();
            }
        }
    }
    name.trim().to_string()
}

fn rate_suffix(rate: f64) -> String {
    if rate == 0.0 || rate == 1.0 {
        return String::new();
    }
    // Go: strconv.FormatFloat(rate, 'f', -1, 32)
    format!(" [{}x]", rate as f32)
}

fn display_name(ib: &Inbound, h: &Host, num: usize) -> String {
    if !h.remark.is_empty() {
        return strip_rate(&h.remark) + &rate_suffix(ib.traffic_rate);
    }
    let mut parts: Vec<String> = [&h.country, &h.region, &h.network, &h.entry, &h.tags].into_iter().filter(|s| !s.is_empty()).cloned().collect();
    if num > 0 {
        parts.push(format!("{num:02}"));
    }
    let name = if parts.is_empty() { if ib.tag.is_empty() { h.address.clone() } else { ib.tag.clone() } } else { parts.join(" ") };
    strip_rate(&name) + &rate_suffix(ib.traffic_rate)
}

/// 与 Go `url.PathEscape` 相同。
pub fn path_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        let keep = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'$' | b'&' | b'+' | b',' | b'=' | b':' | b'@');
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// 与 Go `url.QueryEscape` 相同（空格变 +）。
fn query_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b' ' => out.push('+'),
            b if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') => out.push(b as char),
            b => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn anytls_link(h: &Host, password: &str, name: &str) -> Option<String> {
    // Go 用 url.Values.Encode()：按键名排序
    let mut q = vec![("sni", h.server_name().to_string())];
    if h.allow_insecure {
        q.push(("insecure", "1".into()));
    }
    q.sort_by(|a, b| a.0.cmp(b.0));
    let query: Vec<String> = q.iter().map(|(k, v)| format!("{k}={}", query_escape(v))).collect();
    Some(format!("anytls://{}@{}:{}?{}#{}", path_escape(password), h.address, h.port, query.join("&"), path_escape(name)))
}

fn nyx_link(h: &Host, password: &str, name: &str) -> Option<String> {
    let mut q = vec![("sni", h.server_name().to_string())];
    if h.allow_insecure {
        q.push(("insecure", "1".into()));
    }
    q.sort_by(|a, b| a.0.cmp(b.0));
    let query: Vec<String> = q.iter().map(|(k, v)| format!("{k}={}", query_escape(v))).collect();
    Some(format!("nyx://{}@{}:{}?{}#{}", path_escape(password), h.address, h.port, query.join("&"), path_escape(name)))
}

fn tsubasa_link(ib: &Inbound, h: &Host, password: &str, name: &str) -> Option<String> {
    let port = if h.port > 0 { h.port } else { ib.port };
    // 装成浏览器访问这个网站。不认识这两项的客户端照旧能连
    let look = if ib.site.is_empty() { String::new() } else { format!("&look=quic&sni={}", query_escape(&ib.site)) };
    Some(format!("tsubasa://{}@{}:{}?fec=1&pq=1&obfs=0{look}#{}", path_escape(password), h.address, port, path_escape(name)))
}

/// SS2022 每个用户的 PSK：由用户密钥派生，与节点端用的相同。
pub fn ss_user_key(method: &str, user_secret: &str) -> String {
    let len = if method.contains("256") || method.contains("chacha20") { 32 } else { 16 };
    let mut mac = Hmac::<Sha256>::new_from_slice(user_secret.as_bytes()).expect("HMAC 接受任意长度的密钥");
    mac.update(format!("ss2022-{len}").as_bytes());
    STANDARD.encode(&mac.finalize().into_bytes()[..len])
}

fn ss_link(ib: &Inbound, h: &Host, user_secret: &str, name: &str) -> Option<String> {
    let method = if ib.method.is_empty() { "aes-128-gcm" } else { ib.method.as_str() };
    let creds = if method.starts_with("2022-") {
        let user_key = if user_secret.is_empty() { String::new() } else { ss_user_key(method, user_secret) };
        format!("{method}:{}:{user_key}", ib.password)
    } else {
        format!("{method}:{user_secret}")
    };
    Some(format!("ss://{}@{}:{}#{}", URL_SAFE_NO_PAD.encode(creds), h.address, h.port, path_escape(name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(id: &str, country: &str, region: &str, network: &str, entry: &str) -> Host {
        Host {
            id: id.into(),
            address: "cdn.example".into(),
            port: 443,
            country: country.into(),
            region: region.into(),
            network: network.into(),
            entry: entry.into(),
            ..Default::default()
        }
    }

    #[test]
    fn names_sort_and_numbering_like_go() {
        let at = Inbound { protocol: "anytls".into(), tag: "at".into(), traffic_rate: 1.0, ..Default::default() };
        let rated = Inbound { protocol: "anytls".into(), traffic_rate: 2.0, ..Default::default() };
        let user = User { secret: "p w".into(), ..Default::default() };
        let (h1, h2, h3) = (host("1", "US", "LAX", "GIA", ""), host("2", "US", "LAX", "GIA", ""), host("3", "HK", "", "", ""));
        let mut h4 = host("4", "TW", "", "", "");
        h4.remark = "SeedNet 东京中转 [2x]".into();
        let links = links(
            &user,
            vec![Entry { inbound: &at, host: &h1 }, Entry { inbound: &at, host: &h2 }, Entry { inbound: &at, host: &h3 }, Entry { inbound: &rated, host: &h4 }],
        );
        let names: Vec<&str> = links.iter().map(|l| l.rsplit_once('#').unwrap().1).collect();
        assert_eq!(names, ["HK", "SeedNet%20%E4%B8%9C%E4%BA%AC%E4%B8%AD%E8%BD%AC%20%5B2x%5D", "US%20LAX%20GIA%2001", "US%20LAX%20GIA%2002"]);
        assert_eq!(links[0], "anytls://p%20w@cdn.example:443?sni=cdn.example#HK");
    }

    #[test]
    fn tsubasa_link_names_the_site_only_when_there_is_one() {
        let h = Host { address: "n.example.com".into(), ..Host::default() };
        let mut ib = Inbound { port: 9200, ..Inbound::default() };
        assert_eq!(tsubasa_link(&ib, &h, "pw", "a").unwrap(), "tsubasa://pw@n.example.com:9200?fec=1&pq=1&obfs=0#a");
        ib.site = "www.example.com".into();
        assert_eq!(tsubasa_link(&ib, &h, "pw", "a").unwrap(), "tsubasa://pw@n.example.com:9200?fec=1&pq=1&obfs=0&look=quic&sni=www.example.com#a");
    }

    #[test]
    fn shadowsocks_2022_link_matches_go() {
        // Go 版面板用同样的输入生成的链接，客户端里已有的节点不变
        let ib = Inbound {
            protocol: "shadowsocks".into(),
            method: "2022-blake3-aes-128-gcm".into(),
            password: "AQEBAQEBAQEBAQEBAQEBAQ==".into(),
            traffic_rate: 0.5,
            ..Default::default()
        };
        let h = host("1", "US", "", "", "");
        let link = ss_link(&ib, &h, "0123456789abcdef0123456789abcdef", &display_name(&ib, &h, 0)).unwrap();
        let (creds, rest) = link.strip_prefix("ss://").unwrap().split_once('@').unwrap();
        let creds = String::from_utf8(URL_SAFE_NO_PAD.decode(creds).unwrap()).unwrap();
        assert_eq!(
            creds,
            format!("2022-blake3-aes-128-gcm:AQEBAQEBAQEBAQEBAQEBAQ==:{}", ss_user_key("2022-blake3-aes-128-gcm", "0123456789abcdef0123456789abcdef"))
        );
        assert_eq!(rest, "cdn.example:443#US%20%5B0.5x%5D");
    }
}
