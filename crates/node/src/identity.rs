//! 节点身份证书续期。面板发现节点证书快到期时，先让节点生成新私钥和签名请求，
//! 再把签好的证书发回来。私钥始终不离开节点。

use parking_lot::Mutex;
use rcgen::PublicKeyData;
use rcgen::{CertificateParams, DnType, KeyPair};

use crate::settings::Settings;
use crate::store::write_private;

#[derive(Default)]
pub struct PendingIdentity {
    key: Mutex<Option<KeyPair>>,
}

impl PendingIdentity {
    /// 生成新的 ECDSA P-256 私钥，返回 PEM 格式的签名请求。再次调用会换掉上一把未用的私钥。
    pub fn renew(&self, node_id: &str) -> Result<String, String> {
        let key = KeyPair::generate().map_err(|e| e.to_string())?;
        let mut params = CertificateParams::default();
        params.distinguished_name.push(DnType::OrganizationName, "pulse-node");
        params.distinguished_name.push(DnType::CommonName, node_id);
        let csr = params.serialize_request(&key).map_err(|e| e.to_string())?.pem().map_err(|e| e.to_string())?;
        *self.key.lock() = Some(key);
        Ok(csr)
    }

    /// 保存面板签发的证书和配对的私钥。证书必须与 `renew` 生成的私钥配对、由节点信任的 CA 签发。
    pub fn install(&self, settings: &Settings, chain: &str) -> Result<(), String> {
        let mut pending = self.key.lock();
        let key = pending.as_ref().ok_or("没有待用的新私钥，先 RenewIdentity")?;
        let certs = pulse_link::tls::certs_from_pem(chain.as_bytes(), "证书").map_err(|e| e.to_string())?;
        let (_, leaf) = x509_parser::parse_x509_certificate(&certs[0]).map_err(|e| format!("证书无法解析: {e}"))?;
        if leaf.public_key().raw != key.subject_public_key_info().as_slice() {
            return Err("证书与新私钥不配对".into());
        }
        let ca = std::fs::read(&settings.ca_file).map_err(|e| format!("{}: {e}", settings.ca_file.display()))?;
        let ca = pulse_link::tls::certs_from_pem(&ca, "CA 文件").map_err(|e| e.to_string())?;
        let identity = pulse_link::tls::Identity::from_pem(chain.as_bytes(), key.serialize_pem().as_bytes()).map_err(|e| e.to_string())?;
        verify_chain(&ca, &identity.chain)?;
        // 先写私钥再写证书；两个文件各自原子替换。
        write_private(&settings.key_file, key.serialize_pem().as_bytes()).map_err(|e| format!("保存私钥失败: {e}"))?;
        write_private(&settings.cert_file, chain.as_bytes()).map_err(|e| format!("保存证书失败: {e}"))?;
        *pending = None;
        Ok(())
    }
}

/// 证书由 CA 签发、在有效期内、带客户端用途。
fn verify_chain(ca: &[rustls::pki_types::CertificateDer<'static>], chain: &[rustls::pki_types::CertificateDer<'static>]) -> Result<(), String> {
    let mut roots = rustls::RootCertStore::empty();
    for c in ca {
        roots.add(c.clone()).map_err(|e| e.to_string())?;
    }
    let provider = std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(std::sync::Arc::new(roots), provider).build().map_err(|e| e.to_string())?;
    verifier.verify_client_cert(&chain[0], &chain[1..], rustls::pki_types::UnixTime::now()).map(|_| ()).map_err(|e| format!("证书校验失败: {e}"))
}

#[cfg(test)]
mod tests {
    use rcgen::{BasicConstraints, CertificateSigningRequestParams, ExtendedKeyUsagePurpose, IsCa, Issuer};

    use super::*;

    #[test]
    fn renew_then_install() {
        let dir = std::env::temp_dir().join(format!("pulse-node-identity-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut ca_params = CertificateParams::default();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca_key = KeyPair::generate().unwrap();
        let ca_cert = ca_params.self_signed(&ca_key).unwrap();
        std::fs::write(dir.join("ca.pem"), ca_cert.pem()).unwrap();
        let issuer = Issuer::new(ca_params, ca_key);
        let settings = Settings {
            node_id: "n1".into(),
            panel_addr: "127.0.0.1:1".into(),
            panel_name: "x".into(),
            cert_file: dir.join("node_cert.pem"),
            key_file: dir.join("node_key.pem"),
            ca_file: dir.join("ca.pem"),
            state_dir: dir.clone(),
            metrics_addr: None,
        };

        let pending = PendingIdentity::default();
        assert!(pending.install(&settings, &ca_cert.pem()).is_err(), "没有 renew 不能 install");

        // 面板签发：按 CSR 签一张客户端证书
        let sign = |csr: &str, usage| {
            let mut req = CertificateSigningRequestParams::from_pem(csr).unwrap();
            req.params.extended_key_usages = vec![usage];
            req.signed_by(&issuer).unwrap().pem()
        };
        let csr = pending.renew("n1").unwrap();
        assert!(csr.contains("CERTIFICATE REQUEST"));

        // 只有服务端用途的证书不收
        assert!(pending.install(&settings, &sign(&csr, ExtendedKeyUsagePurpose::ServerAuth)).is_err());
        // 别人的密钥签的证书不收
        let other = PendingIdentity::default().renew("n1").unwrap();
        assert!(pending.install(&settings, &sign(&other, ExtendedKeyUsagePurpose::ClientAuth)).unwrap_err().contains("不配对"));

        let cert = sign(&csr, ExtendedKeyUsagePurpose::ClientAuth);
        pending.install(&settings, &cert).unwrap();
        let saved = pulse_link::tls::Identity::from_pem(&std::fs::read(&settings.cert_file).unwrap(), &std::fs::read(&settings.key_file).unwrap());
        assert!(saved.is_ok());
        assert_eq!(pulse_link::tls::common_name(&saved.unwrap().chain[0]).as_deref(), Some("n1"));
        assert!(pending.install(&settings, &cert).is_err(), "私钥只用一次");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
