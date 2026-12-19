测试专用证书，不是线上的。由面板现有的 Go 代码生成（`internal/cert` 的 `createNodeCA`、`SignCSR`、`IssueServerCert`，节点私钥与 `nodeenroll` 一样是 RSA-4096 PKCS#8），
用来确认线上节点手里的旧证书能直接连 Rust 面板。CA 有效期到 2036 年，节点和面板证书 30 年。面板证书的名字用的是文档保留地址 panel.example.com、198.51.100.10。
