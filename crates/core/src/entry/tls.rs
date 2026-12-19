//! 证书与 TLS 服务端配置。证书随配置下发，整体替换；换证书不影响已有连接。

use std::collections::HashMap;
use std::sync::Arc;

use arc_swap::ArcSwap;
use pulse_api::config::Certificate;
use pulse_api::wire::CertificateStatus;
use rustls::ServerConfig;
use rustls::crypto::aws_lc_rs as provider;
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use sha2::{Digest, Sha256};

#[derive(Debug, thiserror::Error)]
pub(crate) enum CertError {
    #[error("no certificate in PEM")]
    NoCertificate,
    #[error("no private key in PEM")]
    NoKey,
    #[error("bad PEM: {0}")]
    Pem(#[from] std::io::Error),
    #[error("unsupported key: {0}")]
    Key(#[from] rustls::Error),
}

/// 一份配置里的全部证书。
#[derive(Default)]
pub(crate) struct CertSet {
    by_name: HashMap<String, Arc<CertifiedKey>>,
    status: Vec<CertificateStatus>,
}

impl CertSet {
    /// 解析不了的证书跳过并给出警告，不影响其他证书和整份配置。
    pub(crate) fn compile(list: &[Certificate], warnings: &mut Vec<String>) -> Self {
        let mut set = Self::default();
        for (i, c) in list.iter().enumerate() {
            let label = c.names.first().map_or_else(|| format!("#{i}"), Clone::clone);
            if c.names.is_empty() {
                warnings.push(format!("certificate {label}: no names"));
                continue;
            }
            let ck = match parse(c.chain.as_bytes(), c.key.as_bytes()) {
                Ok(ck) => Arc::new(ck),
                Err(e) => {
                    warnings.push(format!("certificate {label}: {e}"));
                    continue;
                }
            };
            for name in &c.names {
                let name = name.trim().trim_end_matches('.').to_ascii_lowercase();
                if set.by_name.insert(name.clone(), ck.clone()).is_some() {
                    warnings.push(format!("certificate {label}: {name} is also in another certificate, the later one wins"));
                }
            }
            let sha256 = ck.end_entity_cert().map(|der| hex(&Sha256::digest(der))).unwrap_or_default();
            set.status.push(CertificateStatus { names: c.names.clone(), sha256 });
        }
        set
    }

    fn get(&self, sni: &str) -> Option<&Arc<CertifiedKey>> {
        let sni = sni.trim_end_matches('.').to_ascii_lowercase();
        if let Some(c) = self.by_name.get(&sni) {
            return Some(c);
        }
        let (_, parent) = sni.split_once('.')?;
        self.by_name.get(&format!("*.{parent}"))
    }

    /// 路由上的域名模式有没有可用的证书。`*.example.com` 只能由同样的通配符证书覆盖。
    pub(crate) fn covers(&self, pattern: &str) -> bool {
        if pattern.starts_with("*.") { self.by_name.contains_key(pattern) } else { self.get(pattern).is_some() }
    }
}

fn parse(chain: &[u8], key: &[u8]) -> Result<CertifiedKey, CertError> {
    let certs: Vec<_> = rustls_pemfile::certs(&mut &chain[..]).collect::<Result<_, _>>()?;
    if certs.is_empty() {
        return Err(CertError::NoCertificate);
    }
    let key = rustls_pemfile::private_key(&mut &key[..])?.ok_or(CertError::NoKey)?;
    let signer = provider::sign::any_supported_type(&key)?;
    let ck = CertifiedKey::new(certs, signer);
    ck.keys_match()?;
    Ok(ck)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 当前生效的证书，按 SNI 选用。
#[derive(Default)]
pub(crate) struct CertStore {
    set: ArcSwap<CertSet>,
}

impl CertStore {
    pub(crate) fn replace(&self, set: CertSet) {
        self.set.store(Arc::new(set));
    }

    pub(crate) fn status(&self) -> Vec<CertificateStatus> {
        self.set.load().status.clone()
    }

    fn get(&self, sni: &str) -> Option<Arc<CertifiedKey>> {
        self.set.load().get(sni).cloned()
    }
}

impl std::fmt::Debug for CertStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CertStore").field("certificates", &self.set.load().status).finish()
    }
}

#[derive(Debug)]
struct Resolver(Arc<CertStore>);

impl ResolvesServerCert for Resolver {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.0.get(hello.server_name()?)
    }
}

/// 所有 TLS 入口共用的配置：TLS 1.2/1.3（含后量子密钥交换）、按 SNI 选证书、会话票据、ALPN h2 与 http/1.1。
pub(crate) fn server_config(store: Arc<CertStore>) -> Arc<ServerConfig> {
    let mut cfg = ServerConfig::builder_with_provider(Arc::new(provider::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("aws-lc 支持默认协议版本")
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(Resolver(store)));
    cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    if let Ok(t) = provider::Ticketer::new() {
        cfg.ticketer = t;
    }
    Arc::new(cfg)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn self_signed(names: &[&str]) -> (String, String) {
        let c = rcgen::generate_simple_self_signed(names.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap();
        (c.cert.pem(), c.signing_key.serialize_pem())
    }

    fn cert(names: &[&str]) -> Certificate {
        let (chain, key) = self_signed(names);
        Certificate { names: names.iter().map(|n| n.to_string()).collect(), chain, key }
    }

    #[test]
    fn lookup_coverage_and_bad_certificates() {
        let mut warnings = Vec::new();
        let mut mismatched = cert(&["m.example.net"]);
        mismatched.key = self_signed(&["other"]).1;
        let set = CertSet::compile(
            &[
                cert(&["a.example.com"]),
                cert(&["*.example.org"]),
                Certificate { names: vec!["b".into()], chain: "junk".into(), key: "junk".into() },
                mismatched,
            ],
            &mut warnings,
        );
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert_eq!(set.status.len(), 2);
        assert_eq!(set.status[0].sha256.len(), 64);

        let store = CertStore::default();
        store.replace(set);
        assert!(store.get("A.Example.com").is_some());
        assert!(store.get("x.example.org").is_some());
        assert!(store.get("x.y.example.org").is_none());
        assert!(store.get("example.org").is_none());
        assert!(store.get("m.example.net").is_none(), "私钥和证书不配对的不能用");

        let set = store.set.load();
        assert!(set.covers("a.example.com") && set.covers("x.example.org") && set.covers("*.example.org"));
        assert!(!set.covers("*.example.com") && !set.covers("b.example.com"));

        store.replace(CertSet::default());
        assert!(store.get("a.example.com").is_none());
    }
}
