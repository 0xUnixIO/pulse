//! 双向 TLS。面板的节点 CA 既签面板的服务端证书，也签各节点的客户端证书；双方都只信任这个 CA。
//!
//! 节点只认 CA、不核对面板证书里的域名或 IP（与旧节点一致），面板换 IP 不用重签证书。
//! 面板证书必须带服务端用途，所以拿到某个节点证书的人也冒充不了面板。

use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::aws_lc_rs as provider;
use rustls::crypto::{WebPkiSupportedAlgorithms, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::{ParsedCertificate, WebPkiClientVerifier};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, ServerConfig, SignatureScheme};

/// 双方在 ALPN 里声明的协议名。
pub const ALPN: &[u8] = b"pulse-node/1";

#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    #[error("{0} 里没有证书")]
    NoCertificate(&'static str),
    #[error("{0} 里没有私钥")]
    NoKey(&'static str),
    #[error("PEM 格式错误: {0}")]
    Pem(#[from] std::io::Error),
    #[error(transparent)]
    Rustls(#[from] rustls::Error),
    #[error("无法用 CA 校验对方证书: {0}")]
    Verifier(#[from] rustls::server::VerifierBuilderError),
}

/// 本端出示的证书链和私钥。
pub struct Identity {
    pub chain: Vec<CertificateDer<'static>>,
    pub key: PrivateKeyDer<'static>,
}

impl Identity {
    pub fn from_pem(chain: &[u8], key: &[u8]) -> Result<Self, TlsError> {
        let chain = certs_from_pem(chain, "证书")?;
        let key = rustls_pemfile::private_key(&mut &key[..])?.ok_or(TlsError::NoKey("私钥文件"))?;
        Ok(Self { chain, key })
    }
}

pub fn certs_from_pem(pem: &[u8], what: &'static str) -> Result<Vec<CertificateDer<'static>>, TlsError> {
    let certs: Vec<_> = rustls_pemfile::certs(&mut &pem[..]).collect::<Result<_, _>>()?;
    if certs.is_empty() {
        return Err(TlsError::NoCertificate(what));
    }
    Ok(certs)
}

fn roots(ca: &[CertificateDer<'static>]) -> Result<RootCertStore, TlsError> {
    let mut roots = RootCertStore::empty();
    for c in ca {
        roots.add(c.clone())?;
    }
    Ok(roots)
}

/// 节点连面板用。面板证书必须由 `ca` 签发并带服务端用途，不核对服务器名。
pub fn client_config(ca: &[CertificateDer<'static>], me: Identity) -> Result<Arc<ClientConfig>, TlsError> {
    let provider = provider::default_provider();
    let verifier = PinnedCa { roots: roots(ca)?, algs: provider.signature_verification_algorithms };
    let mut cfg = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_client_auth_cert(me.chain, me.key)?;
    cfg.alpn_protocols = vec![ALPN.to_vec()];
    Ok(Arc::new(cfg))
}

/// 面板接受节点连接用。没有证书或证书不是 `ca` 签发的连接在握手时就被拒绝。
pub fn server_config(ca: &[CertificateDer<'static>], me: Identity) -> Result<Arc<ServerConfig>, TlsError> {
    let provider = Arc::new(provider::default_provider());
    let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots(ca)?), provider.clone()).build()?;
    let mut cfg = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(verifier)
        .with_single_cert(me.chain, me.key)?;
    cfg.alpn_protocols = vec![ALPN.to_vec()];
    Ok(Arc::new(cfg))
}

#[derive(Debug)]
struct PinnedCa {
    roots: RootCertStore,
    algs: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinnedCa {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let cert = ParsedCertificate::try_from(end_entity)?;
        rustls::client::verify_server_cert_signed_by_trust_anchor(&cert, &self.roots, intermediates, now, self.algs.all)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.algs)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

/// 证书 Subject 的 CN。节点证书的 CN 是节点 ID。
pub fn common_name(cert: &CertificateDer<'_>) -> Option<String> {
    let (_, c) = x509_parser::parse_x509_certificate(cert).ok()?;
    c.subject().iter_common_name().next()?.as_str().ok().map(str::to_owned)
}

/// 证书到期时间，Unix 秒。
pub fn not_after(cert: &CertificateDer<'_>) -> Option<i64> {
    let (_, c) = x509_parser::parse_x509_certificate(cert).ok()?;
    Some(c.validity().not_after.timestamp())
}

#[cfg(test)]
mod tests {
    use rcgen::{BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::{TlsAcceptor, TlsConnector};

    use super::*;

    struct Ca {
        cert: CertificateDer<'static>,
        issuer: Issuer<'static, KeyPair>,
    }

    fn new_ca() -> Ca {
        let mut p = CertificateParams::default();
        p.distinguished_name.push(DnType::CommonName, "pulse-node-ca");
        p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let key = KeyPair::generate().unwrap();
        let cert = p.self_signed(&key).unwrap().der().clone();
        Ca { cert, issuer: Issuer::new(p, key) }
    }

    fn leaf(ca: &Ca, cn: &str, san: &[&str], usage: ExtendedKeyUsagePurpose) -> Identity {
        let mut p = CertificateParams::new(san.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap();
        p.distinguished_name.push(DnType::OrganizationName, "pulse-node");
        p.distinguished_name.push(DnType::CommonName, cn);
        p.extended_key_usages = vec![usage];
        let key = KeyPair::generate().unwrap();
        let cert = p.signed_by(&key, &ca.issuer).unwrap();
        Identity::from_pem(cert.pem().as_bytes(), key.serialize_pem().as_bytes()).unwrap()
    }

    /// 握手并互发一句话；返回面板看到的节点 CN，握手失败返回 `None`。
    async fn connect(server: Arc<ServerConfig>, client: Arc<ClientConfig>) -> Option<String> {
        connect_as(server, client, "panel.test").await
    }

    async fn connect_as(server: Arc<ServerConfig>, client: Arc<ClientConfig>, name: &str) -> Option<String> {
        let (a, b) = tokio::io::duplex(4096);
        let srv = tokio::spawn(async move {
            let mut s = TlsAcceptor::from(server).accept(b).await.ok()?;
            let cn = common_name(&s.get_ref().1.peer_certificates()?[0]);
            assert_eq!(s.get_ref().1.alpn_protocol(), Some(ALPN));
            s.write_all(b"hi").await.ok()?;
            s.flush().await.ok()?;
            cn
        });
        let name = ServerName::try_from(name.to_string()).unwrap();
        if let Ok(mut c) = TlsConnector::from(client).connect(name, a).await {
            let mut buf = [0u8; 2];
            let _ = c.read_exact(&mut buf).await;
        }
        srv.await.unwrap()
    }

    #[tokio::test]
    async fn mutual_tls_identifies_the_node() {
        let ca = new_ca();
        let server = server_config(std::slice::from_ref(&ca.cert), leaf(&ca, "panel", &["panel.test"], ExtendedKeyUsagePurpose::ServerAuth)).unwrap();
        let node = leaf(&ca, "164773929058045952", &[], ExtendedKeyUsagePurpose::ClientAuth);
        assert!(not_after(&node.chain[0]).unwrap() > 0);
        let client = client_config(std::slice::from_ref(&ca.cert), node).unwrap();
        assert_eq!(connect(server.clone(), client.clone()).await.as_deref(), Some("164773929058045952"));
        // 按 IP 连、证书里没有这个 IP 也行：只认 CA
        assert_eq!(connect_as(server.clone(), client.clone(), "198.51.100.10").await.as_deref(), Some("164773929058045952"));

        // 同一 CA 签的节点证书（只有客户端用途）不能冒充面板
        let node_as_panel =
            server_config(std::slice::from_ref(&ca.cert), leaf(&ca, "164773929058045953", &["panel.test"], ExtendedKeyUsagePurpose::ClientAuth)).unwrap();
        assert_eq!(connect(node_as_panel, client).await, None);

        // 别的 CA 签的节点证书被拒
        let other = new_ca();
        let stranger = client_config(std::slice::from_ref(&ca.cert), leaf(&other, "evil", &[], ExtendedKeyUsagePurpose::ClientAuth)).unwrap();
        assert_eq!(connect(server.clone(), stranger).await, None);

        // 面板证书不是这个 CA 签的，节点不连
        let fake_panel = server_config(std::slice::from_ref(&ca.cert), leaf(&other, "panel", &["panel.test"], ExtendedKeyUsagePurpose::ServerAuth)).unwrap();
        let client = client_config(std::slice::from_ref(&ca.cert), leaf(&ca, "n", &[], ExtendedKeyUsagePurpose::ClientAuth)).unwrap();
        assert_eq!(connect(fake_panel, client).await, None);
    }
}
