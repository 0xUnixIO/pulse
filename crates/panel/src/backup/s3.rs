//! Cloudflare R2 的 S3 兼容接口：AWS SigV4 签名手写（hmac + sha2），只用到上传、下载、列举、删除。
//!
//! 出错信息会显示给管理员、写进日志，所以里面不能有密钥：签名只放在请求头里，reqwest 的错误去掉 URL。

use std::sync::LazyLock;
use std::time::Duration;

use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use reqwest::{Method, Url};
use sha2::{Digest, Sha256};

/// 待签名的请求。`path` 未编码，以 `/` 开头；`query`、`headers` 也是原值。
pub struct Request<'a> {
    pub method: &'a str,
    pub host: &'a str,
    pub path: &'a str,
    pub query: &'a [(&'a str, &'a str)],
    /// 除 `host` 外要签名的头，名字用小写；`x-amz-date` 必须在内。
    pub headers: &'a [(&'a str, &'a str)],
    pub payload_hash: &'a str,
}

/// 签名用的凭据和作用域。
pub struct Signer<'a> {
    pub access_key_id: &'a str,
    pub secret_key: &'a str,
    pub region: &'a str,
    pub service: &'a str,
}

impl Signer<'_> {
    /// `Authorization` 头的值。
    pub fn authorization(&self, req: &Request, t: DateTime<Utc>) -> String {
        let amz_date = t.format("%Y%m%dT%H%M%SZ").to_string();
        let date = t.format("%Y%m%d").to_string();

        let mut headers: Vec<(String, String)> = req.headers.iter().map(|(k, v)| (k.to_ascii_lowercase(), collapse_spaces(v))).collect();
        headers.push(("host".into(), req.host.to_string()));
        headers.sort();
        let signed_headers = headers.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(";");
        let canonical_headers: String = headers.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
        let canonical_request =
            [req.method, &uri_encode(req.path, true), &canonical_query(req.query), &canonical_headers, &signed_headers, req.payload_hash].join("\n");

        let scope = format!("{date}/{}/{}/aws4_request", self.region, self.service);
        let string_to_sign = format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}", sha256_hex(canonical_request.as_bytes()));
        let key = [date.as_bytes(), self.region.as_bytes(), self.service.as_bytes(), b"aws4_request"]
            .iter()
            .fold(format!("AWS4{}", self.secret_key).into_bytes(), |k, part| hmac_sha256(&k, part));
        let signature = hex::encode(hmac_sha256(&key, string_to_sign.as_bytes()));
        format!("AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}", self.access_key_id)
    }
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC 接受任意长度的密钥");
    m.update(data);
    m.finalize().into_bytes().to_vec()
}

fn collapse_spaces(v: &str) -> String {
    v.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// SigV4 的 URI 编码：只保留非保留字符，其余 `%XX`（大写）；路径里的 `/` 按需保留。
pub fn uri_encode(s: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b'/' if keep_slash => out.push('/'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn canonical_query(query: &[(&str, &str)]) -> String {
    let mut pairs: Vec<(String, String)> = query.iter().map(|(k, v)| (uri_encode(k, false), uri_encode(v, false))).collect();
    pairs.sort();
    pairs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&")
}

/// 桶里的一个对象。
#[derive(Clone, Debug, PartialEq)]
pub struct Object {
    pub key: String,
    pub last_modified: Option<DateTime<Utc>>,
    pub size: i64,
}

static CLIENT: LazyLock<reqwest::Client> =
    LazyLock::new(|| reqwest::Client::builder().connect_timeout(Duration::from_secs(15)).timeout(Duration::from_secs(600)).build().unwrap_or_default());

/// 一个桶（路径风格 `https://<endpoint>/<bucket>/<key>`）。
pub struct Bucket {
    /// 只有协议、主机和端口。
    pub endpoint: Url,
    pub name: String,
    pub access_key_id: String,
    pub secret_key: String,
}

impl std::fmt::Debug for Bucket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bucket").field("endpoint", &self.endpoint.as_str()).field("name", &self.name).finish_non_exhaustive()
    }
}

impl Bucket {
    async fn send(&self, method: Method, key: Option<&str>, query: &[(&str, &str)], body: Option<Vec<u8>>) -> Result<reqwest::Response, String> {
        let path = match key {
            Some(k) => format!("/{}/{k}", self.name),
            None => format!("/{}", self.name),
        };
        let host = match (self.endpoint.host_str(), self.endpoint.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_string(),
            (None, _) => return Err("R2 地址无效".into()),
        };
        let payload_hash = sha256_hex(body.as_deref().unwrap_or_default());
        let now = Utc::now();
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let mut headers = vec![("x-amz-content-sha256", payload_hash.as_str()), ("x-amz-date", amz_date.as_str())];
        if body.is_some() {
            headers.push(("content-type", "application/octet-stream"));
        }
        let signer = Signer { access_key_id: &self.access_key_id, secret_key: &self.secret_key, region: "auto", service: "s3" };
        let auth =
            signer.authorization(&Request { method: method.as_str(), host: &host, path: &path, query, headers: &headers, payload_hash: &payload_hash }, now);

        // 地址自己拼，保证服务端看到的路径、参数与签名时的编码一致。
        let mut url = format!("{}://{host}{}", self.endpoint.scheme(), uri_encode(&path, true));
        if !query.is_empty() {
            url.push('?');
            url.push_str(&canonical_query(query));
        }
        let url = Url::parse(&url).map_err(|_| "R2 地址无效".to_string())?;
        let mut req = CLIENT.request(method, url).header("authorization", auth);
        for (k, v) in &headers {
            req = req.header(*k, *v);
        }
        if let Some(b) = body {
            req = req.body(b);
        }
        let resp = req.send().await.map_err(|e| format!("请求 R2 失败: {}", e.without_url()))?;
        if resp.status().as_u16() >= 300 {
            let status = resp.status().as_u16();
            let text = read_limited(resp, 1024, true).await.unwrap_or_default();
            return Err(format!("R2 返回错误 {status}: {}", String::from_utf8_lossy(&text)));
        }
        Ok(resp)
    }

    pub async fn put(&self, key: &str, data: Vec<u8>) -> Result<(), String> {
        self.send(Method::PUT, Some(key), &[], Some(data)).await.map(drop)
    }

    /// 下载整个对象，超过 `max` 字节报错。
    pub async fn get(&self, key: &str, max: usize) -> Result<Vec<u8>, String> {
        let resp = self.send(Method::GET, Some(key), &[], None).await?;
        read_limited(resp, max, false).await
    }

    pub async fn delete(&self, key: &str) -> Result<(), String> {
        self.send(Method::DELETE, Some(key), &[], None).await.map(drop)
    }

    /// 列出前缀下的全部对象（自动翻页）。
    pub async fn list(&self, prefix: &str) -> Result<Vec<Object>, String> {
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let mut query = vec![("list-type", "2"), ("prefix", prefix)];
            if let Some(t) = &token {
                query.push(("continuation-token", t.as_str()));
            }
            let resp = self.send(Method::GET, None, &query, None).await?;
            let body = read_limited(resp, 8 << 20, false).await?;
            let (objects, next) = parse_list(&String::from_utf8_lossy(&body));
            out.extend(objects);
            match next {
                Some(t) if Some(&t) != token.as_ref() => token = Some(t),
                _ => return Ok(out),
            }
        }
    }
}

/// 读响应体，最多 `max` 字节；`truncate` 为真时截断，否则超出即报错。
async fn read_limited(mut resp: reqwest::Response, max: usize, truncate: bool) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("读取 R2 响应失败: {}", e.without_url()))? {
        if buf.len() + chunk.len() > max {
            if truncate {
                buf.extend_from_slice(&chunk[..max - buf.len()]);
                return Ok(buf);
            }
            return Err(format!("R2 对象超过 {} MiB", max >> 20));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

/// 解析 ListObjectsV2 的 XML：对象列表，以及还有下一页时的续页令牌。
pub fn parse_list(xml: &str) -> (Vec<Object>, Option<String>) {
    let objects = blocks(xml, "Contents")
        .map(|c| Object {
            key: tag(c, "Key").map(unescape).unwrap_or_default(),
            last_modified: tag(c, "LastModified").and_then(crate::time::parse),
            size: tag(c, "Size").and_then(|s| s.trim().parse().ok()).unwrap_or(0),
        })
        .filter(|o| !o.key.is_empty())
        .collect();
    let truncated = tag(xml, "IsTruncated").is_some_and(|v| v.trim() == "true");
    let next = tag(xml, "NextContinuationToken").map(unescape).filter(|t| truncated && !t.is_empty());
    (objects, next)
}

fn blocks<'a>(xml: &'a str, name: &str) -> impl Iterator<Item = &'a str> {
    let (open, close) = (format!("<{name}>"), format!("</{name}>"));
    let mut rest = xml;
    std::iter::from_fn(move || {
        let start = rest.find(&open)? + open.len();
        let len = rest[start..].find(&close)?;
        let block = &rest[start..start + len];
        rest = &rest[start + len + close.len()..];
        Some(block)
    })
}

fn tag<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    blocks(xml, name).next()
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Utc> {
        crate::time::parse(s).unwrap()
    }

    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    /// AWS SigV4 测试套件的 get-vanilla。
    #[test]
    fn aws_test_suite_get_vanilla() {
        let signer = Signer { access_key_id: "AKIDEXAMPLE", secret_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY", region: "us-east-1", service: "service" };
        let req = Request {
            method: "GET",
            host: "example.amazonaws.com",
            path: "/",
            query: &[],
            headers: &[("X-Amz-Date", "20150830T123600Z")],
            payload_hash: EMPTY,
        };
        assert_eq!(
            signer.authorization(&req, at("2015-08-30T12:36:00Z")),
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, SignedHeaders=host;x-amz-date, \
             Signature=5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31"
        );
    }

    /// S3 文档里的示例（GET Object 带 Range、ListObjects 带参数）。
    #[test]
    fn aws_s3_examples() {
        let signer =
            Signer { access_key_id: "AKIAIOSFODNN7EXAMPLE", secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY", region: "us-east-1", service: "s3" };
        let t = at("2013-05-24T00:00:00Z");
        let get = Request {
            method: "GET",
            host: "examplebucket.s3.amazonaws.com",
            path: "/test.txt",
            query: &[],
            headers: &[("range", "bytes=0-9"), ("x-amz-content-sha256", EMPTY), ("x-amz-date", "20130524T000000Z")],
            payload_hash: EMPTY,
        };
        assert!(signer.authorization(&get, t).ends_with("Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"));
        let list = Request {
            method: "GET",
            host: "examplebucket.s3.amazonaws.com",
            path: "/",
            query: &[("prefix", "J"), ("max-keys", "2")],
            headers: &[("x-amz-content-sha256", EMPTY), ("x-amz-date", "20130524T000000Z")],
            payload_hash: EMPTY,
        };
        assert!(signer.authorization(&list, t).ends_with("Signature=34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7"));
    }

    #[test]
    fn encoding() {
        assert_eq!(uri_encode("/b/a b+c~_.-é", true), "/b/a%20b%2Bc~_.-%C3%A9");
        assert_eq!(uri_encode("a/b", false), "a%2Fb");
        assert_eq!(canonical_query(&[("prefix", "x y"), ("list-type", "2")]), "list-type=2&prefix=x%20y");
    }

    #[test]
    fn list_xml() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult><Name>b</Name><IsTruncated>true</IsTruncated>
            <Contents><Key>pulse_backup_1.zip</Key><LastModified>2026-12-18T01:02:03.000Z</LastModified><Size>42</Size></Contents>
            <Contents><Key>a&amp;b</Key><Size>7</Size></Contents>
            <NextContinuationToken>tok&amp;1</NextContinuationToken></ListBucketResult>"#;
        let (objs, next) = parse_list(xml);
        assert_eq!(objs.len(), 2);
        assert_eq!(objs[0], Object { key: "pulse_backup_1.zip".into(), last_modified: Some(at("2026-12-18T01:02:03Z")), size: 42 });
        assert_eq!((objs[1].key.as_str(), objs[1].last_modified, objs[1].size), ("a&b", None, 7));
        assert_eq!(next.as_deref(), Some("tok&1"));
        assert_eq!(parse_list("<IsTruncated>false</IsTruncated><NextContinuationToken>x</NextContinuationToken>").1, None);
    }
}
