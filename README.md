# Pulse

代理面板加节点程序，全部用 Rust 写成。`pulse-panel` 管用户、套餐和订阅，`pulse-node` 跑在每台节点上处理代理流量；节点主动用 mTLS 长连接连回面板，配置改了秒级下发。

## 功能

- 协议：AnyTLS、Shadowsocks 2022；节点自己终止 TLS，证书由面板用 Cloudflare DNS 申请后下发
- 中转加落地：中转节点不解密，把 TLS 连同客户端真实 IP（PROXY v2）转给落地，由落地认证用户和出站
- 按服务器网卡实测流量计费：上传加下载（含包头、重传、握手，中转那一跳也分到用户）× 线路倍率
- 用户额度、有效期、流量倍率，标准订阅链接
- 套餐加 Stripe 付款、用户分组、工单、公告、审计日志、备份到 R2
- 监控指标只在本机提供（节点 `127.0.0.1:9101`，面板 `127.0.0.1:9102`），由推送代理送到 Grafana

## 安装

**面板**（需要现成的 PostgreSQL 14 以上）

```bash
bash <(curl -fsSL https://raw.githubusercontent.com/0xUnixIO/pulse/main/scripts/install.sh) panel \
  --database-url=postgres://用户:密码@主机:5432/pulse
```

**节点**：面板「节点」→「添加节点」复制安装命令到节点机器运行。节点主动外连，NAT 后面的机器也能用。

详见 [INSTALL.md](INSTALL.md)，开发参见 [DEVELOPMENT.md](DEVELOPMENT.md)。

## License

[AGPL-3.0](LICENSE)
