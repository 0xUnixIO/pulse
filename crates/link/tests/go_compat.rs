//! 用 Go 面板代码生成的证书握手：线上节点现有的证书和 CA 不用重签就能用。

use std::path::Path;

use pulse_link::tls::{ALPN, Identity, certs_from_pem, client_config, common_name, server_config};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::{TlsAcceptor, TlsConnector};

fn read(name: &str) -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/go-node-ca").join(name)).unwrap()
}

#[tokio::test]
async fn certificates_issued_by_the_go_panel_work() {
    let ca = certs_from_pem(&read("ca.pem"), "CA").unwrap();
    let server = server_config(&ca, Identity::from_pem(&read("server.pem"), &read("server.key")).unwrap()).unwrap();
    let client = client_config(&ca, Identity::from_pem(&read("node.pem"), &read("node.key")).unwrap()).unwrap();

    let (a, b) = tokio::io::duplex(1 << 16);
    let srv = tokio::spawn(async move {
        let mut s = TlsAcceptor::from(server).accept(b).await.unwrap();
        assert_eq!(s.get_ref().1.alpn_protocol(), Some(ALPN));
        let cn = common_name(&s.get_ref().1.peer_certificates().unwrap()[0]);
        s.write_all(b"ok").await.unwrap();
        s.flush().await.unwrap();
        cn
    });
    // 节点按面板 IP 连接
    let mut c = TlsConnector::from(client).connect(ServerName::try_from("198.51.100.10").unwrap(), a).await.unwrap();
    let mut buf = [0u8; 2];
    c.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"ok");
    assert_eq!(srv.await.unwrap().as_deref(), Some("164773929058045952"));
}
