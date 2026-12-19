//! 节点 CA：给节点签发身份证书（注册、续期），给面板签发节点长连接用的服务端证书。
//! 沿用 Go 面板建的 CA（`node_ca_cert.pem` / `node_ca_key.pem`，RSA PKCS#1 或 PKCS#8、EC 都行），
//! 已注册的节点不用重新注册。

use std::path::Path;
use std::sync::Arc;

use pulse_link::tls::Identity;
use rcgen::{
    CertificateParams, CertificateSigningRequestParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair, KeyUsagePurpose, SanType,
};
use rustls::pki_types::CertificateDer;
use time::{Duration, OffsetDateTime};

/// 节点身份证书的有效期。面板在到期前 30 天自动续期。
pub const NODE_CERT_DAYS: i64 = 365;

pub struct NodeCa {
    issuer: Issuer<'static, KeyPair>,
    cert_pem: String,
    cert_der: CertificateDer<'static>,
}

impl NodeCa {
    pub fn load(cert: &Path, key: &Path) -> Result<Self, String> {
        let cert_pem = std::fs::read_to_string(cert).map_err(|e| format!("读节点 CA 证书 {}: {e}", cert.display()))?;
        let key_pem = std::fs::read_to_string(key).map_err(|e| format!("读节点 CA 私钥 {}: {e}", key.display()))?;
        Self::from_pem(&cert_pem, &key_pem)
    }

    /// 读 CA；两个文件都不存在时（新装）生成一个新的 CA 并保存，私钥只有本用户可读。
    pub fn load_or_create(cert: &Path, key: &Path) -> Result<Self, String> {
        match (cert.exists(), key.exists()) {
            (true, true) => Self::load(cert, key),
            (false, false) => {
                let key_pair = KeyPair::generate().map_err(|e| e.to_string())?;
                let mut p = CertificateParams::default();
                p.distinguished_name = DistinguishedName::new();
                p.distinguished_name.push(DnType::CommonName, "pulse node CA");
                p.distinguished_name.push(DnType::OrganizationName, "pulse");
                p.is_ca = IsCa::Ca(rcgen::BasicConstraints::Constrained(0));
                p.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign, KeyUsagePurpose::DigitalSignature];
                let now = OffsetDateTime::now_utc();
                p.not_before = now - Duration::minutes(1);
                p.not_after = now + Duration::days(3650);
                p.serial_number = Some(rand::random::<[u8; 16]>().to_vec().into());
                let ca = p.self_signed(&key_pair).map_err(|e| e.to_string())?;
                write_file(key, key_pair.serialize_pem().as_bytes(), 0o600).map_err(|e| format!("保存节点 CA 私钥 {}: {e}", key.display()))?;
                write_file(cert, ca.pem().as_bytes(), 0o644).map_err(|e| format!("保存节点 CA 证书 {}: {e}", cert.display()))?;
                tracing::info!(cert = %cert.display(), "已生成新的节点 CA");
                Self::from_pem(&ca.pem(), &key_pair.serialize_pem())
            }
            _ => Err(format!("节点 CA 证书 {} 和私钥 {} 只找到一个", cert.display(), key.display())),
        }
    }

    pub fn from_pem(cert_pem: &str, key_pem: &str) -> Result<Self, String> {
        let key = load_key(key_pem)?;
        let cert_der = pulse_link::tls::certs_from_pem(cert_pem.as_bytes(), "节点 CA 证书")
            .map_err(|e| e.to_string())?
            .into_iter()
            .next()
            .ok_or("节点 CA 证书文件里没有证书")?;
        let issuer = Issuer::from_ca_cert_der(&cert_der, key).map_err(|e| format!("节点 CA 证书与私钥不匹配或无法解析: {e}"))?;
        Ok(Self { issuer, cert_pem: cert_pem.to_string(), cert_der })
    }

    pub fn cert_pem(&self) -> &str {
        &self.cert_pem
    }

    pub fn cert_der(&self) -> CertificateDer<'static> {
        self.cert_der.clone()
    }

    /// 按节点的证书请求签发身份证书：CN 是节点 id，只能用于客户端认证。请求里的其他内容一律忽略。
    pub fn sign_node_csr(&self, csr_pem: &str, node_id: &str) -> Result<String, String> {
        if node_id.is_empty() {
            return Err("node id is required".into());
        }
        let mut csr = CertificateSigningRequestParams::from_pem(csr_pem).map_err(|e| format!("invalid csr: {e}"))?;
        let mut p = CertificateParams::default();
        p.distinguished_name = DistinguishedName::new();
        p.distinguished_name.push(DnType::CommonName, node_id);
        p.distinguished_name.push(DnType::OrganizationName, "pulse-node");
        p.subject_alt_names = vec![SanType::URI(format!("pulse-node://{node_id}").try_into().map_err(|e| format!("node id: {e}"))?)];
        let now = OffsetDateTime::now_utc();
        p.not_before = now - Duration::minutes(1);
        p.not_after = now + Duration::days(NODE_CERT_DAYS);
        p.key_usages = vec![KeyUsagePurpose::DigitalSignature, KeyUsagePurpose::KeyEncipherment];
        p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        p.is_ca = IsCa::ExplicitNoCa;
        p.serial_number = Some(rand::random::<[u8; 16]>().to_vec().into());
        csr.params = p;
        Ok(csr.signed_by(&self.issuer).map_err(|e| format!("sign certificate: {e}"))?.pem())
    }

    /// 面板在节点长连接上出示的证书。每次启动新生成，节点只认 CA，不校验域名。
    pub fn panel_identity(&self) -> Result<Identity, String> {
        let key = KeyPair::generate().map_err(|e| e.to_string())?;
        let mut p = CertificateParams::new(vec!["pulse-panel".to_string()]).map_err(|e| e.to_string())?;
        p.distinguished_name = DistinguishedName::new();
        p.distinguished_name.push(DnType::CommonName, "pulse-panel");
        p.distinguished_name.push(DnType::OrganizationName, "pulse");
        let now = OffsetDateTime::now_utc();
        p.not_before = now - Duration::minutes(1);
        p.not_after = now + Duration::days(397);
        p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        p.serial_number = Some(rand::random::<[u8; 16]>().to_vec().into());
        let cert = p.signed_by(&key, &self.issuer).map_err(|e| e.to_string())?;
        Identity::from_pem(format!("{}{}", cert.pem(), self.cert_pem).as_bytes(), key.serialize_pem().as_bytes()).map_err(|e| e.to_string())
    }

    /// 节点长连接的 TLS 配置：要求节点出示本 CA 签发的证书。
    pub fn link_server_config(&self) -> Result<Arc<rustls::ServerConfig>, String> {
        pulse_link::tls::server_config(&[self.cert_der()], self.panel_identity()?).map_err(|e| e.to_string())
    }
}

fn write_file(path: &Path, data: &[u8], mode: u32) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(path)?;
    f.write_all(data)?;
    f.sync_all()
}

/// CA 私钥：Go 生成的是 PKCS#1 的 RSA 私钥，rcgen 要指明签名算法才能用。
fn load_key(pem: &str) -> Result<KeyPair, String> {
    let rsa = pem.contains("BEGIN RSA PRIVATE KEY");
    let k = if rsa { KeyPair::from_pem_and_sign_algo(pem, &rcgen::PKCS_RSA_SHA256) } else { KeyPair::from_pem(pem) };
    match k {
        Ok(k) => Ok(k),
        // PKCS#8 包装的 RSA 私钥：自动识别会失败，按 RSA 再试一次
        Err(_) if !rsa => KeyPair::from_pem_and_sign_algo(pem, &rcgen::PKCS_RSA_SHA256).map_err(|e| format!("节点 CA 私钥无法解析: {e}")),
        Err(e) => Err(format!("节点 CA 私钥无法解析: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../link/tests/fixtures/go-node-ca").join(name)).unwrap()
    }

    #[test]
    fn signs_node_certs_with_the_go_ca() {
        let ca = NodeCa::from_pem(&fixture("ca.pem"), &fixture("ca.key")).unwrap();
        let key = KeyPair::generate().unwrap();
        let mut req = CertificateParams::new(vec!["ignored.example".to_string()]).unwrap();
        req.distinguished_name.push(DnType::CommonName, "someone-else");
        let csr = req.serialize_request(&key).unwrap().pem().unwrap();
        let pem = ca.sign_node_csr(&csr, "node-42").unwrap();
        let der = pulse_link::tls::certs_from_pem(pem.as_bytes(), "x").unwrap().remove(0);
        // CN 由面板决定，不信请求里写的
        assert_eq!(pulse_link::tls::common_name(&der).as_deref(), Some("node-42"));
        let days = (pulse_link::tls::not_after(&der).unwrap() - chrono::Utc::now().timestamp()) / 86400;
        assert!((364..=365).contains(&days), "{days}");
        assert!(ca.sign_node_csr("not a csr", "n").is_err());
    }

    #[test]
    fn creates_a_ca_on_first_start_and_reuses_it() {
        let dir = std::env::temp_dir().join(format!("pulse-ca-{}", rand::random::<u64>()));
        let (cert, key) = (dir.join("ca.pem"), dir.join("ca.key"));
        let a = NodeCa::load_or_create(&cert, &key).unwrap();
        let b = NodeCa::load_or_create(&cert, &key).unwrap();
        assert_eq!(a.cert_pem(), b.cert_pem());
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&key).unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::remove_file(&key).unwrap();
        assert!(NodeCa::load_or_create(&cert, &key).is_err(), "只剩证书时不能悄悄换 CA");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn panel_identity_is_accepted_by_nodes() {
        let ca = NodeCa::from_pem(&fixture("ca.pem"), &fixture("ca.key")).unwrap();
        // 用节点那边的 TLS 配置（只认这个 CA）验证面板证书能握手
        let server = ca.link_server_config().unwrap();
        let node = pulse_link::tls::Identity::from_pem(fixture("node.pem").as_bytes(), fixture("node.key").as_bytes()).unwrap();
        let client = pulse_link::tls::client_config(&[ca.cert_der()], node).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = l.local_addr().unwrap();
            let srv = tokio::spawn(async move {
                let (tcp, _) = l.accept().await.unwrap();
                let tls = tokio_rustls::TlsAcceptor::from(server).accept(tcp).await.unwrap();
                let peer = tls.get_ref().1.peer_certificates().unwrap()[0].clone();
                pulse_link::tls::common_name(&peer)
            });
            let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
            let name = rustls::pki_types::ServerName::try_from("anything").unwrap();
            tokio_rustls::TlsConnector::from(client).connect(name, tcp).await.unwrap();
            assert!(srv.await.unwrap().is_some());
        });
    }
}
