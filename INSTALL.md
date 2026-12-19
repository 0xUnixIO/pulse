# 生产安装指南

Pulse 由两个程序组成，都是不依赖系统库的单文件，只支持 Linux（x86_64、aarch64）加 systemd：

- **pulse-panel**：面板。管理后台、用户页、订阅、记账、证书申请，同一个端口也接节点的 mTLS 长连接。
- **pulse-node**：节点。处理 AnyTLS 和 Shadowsocks 2022 流量，主动连回面板，本身不需要开放管理端口。

面板需要 PostgreSQL 14 以上。

## 1. 安装面板

```bash
bash <(curl -fsSL https://raw.githubusercontent.com/0xUnixIO/pulse/main/scripts/install.sh) panel \
  --database-url=postgres://用户:密码@主机:5432/pulse --listen=:8080
```

脚本会：

- 下载 `pulse-panel` 并核对 sha256，装到 `/usr/local/bin`；
- 写 `/etc/pulse/pulse-panel.env`（只有 root 可读）；
- 装 systemd 服务 `pulse-panel`，工作目录 `/var/lib/pulse`；
- 首次启动时自动建表，并在 `/var/lib/pulse` 生成节点 CA（`node_ca_cert.pem`、`node_ca_key.pem`，**要备份**，丢了所有节点都得重新注册）。

然后打开 `http://<面板地址>:8080/panel/` 设置管理员。

### 可选配置

写进 `/etc/pulse/pulse-panel.env`，然后 `systemctl restart pulse-panel`：

| 变量 | 作用 |
|---|---|
| `PULSE_GRAFANA_URL` | 后台首页"流量图表"按钮跳转的地址 |
| `PULSE_METRICS_ADDR` | 指标端口，默认 `127.0.0.1:9102`；`off` 关闭 |
| `PULSE_NODE_LINK_URL` | 节点连面板用的地址，默认用节点注册时访问的那个地址；注册走反向代理、节点连接要直连另一个地址时填 |

Cloudflare 令牌、Stripe 付款、R2 备份等在后台「设置」里配置。

### 放在反向代理后面

网页可以走 Cloudflare 等反向代理，但**节点连接必须直达面板端口**：节点用 mTLS 连接，同一端口按第一个字节区分 TLS 和 HTTP，代理会把它拦下。另外注册接口 `/v1/node-enroll` 不能被 Cloudflare Access 之类的登录拦截。

### 升级面板

```bash
bash <(curl -fsSL https://raw.githubusercontent.com/0xUnixIO/pulse/main/scripts/install.sh) panel
```

已有配置时只换程序并重启；新版本的数据库迁移在启动时自动执行。

## 2. 添加节点

1. 面板「节点」→「添加节点」，填名称和地址。
2. 生成安装命令（一次性令牌，默认 1 小时内有效），复制到节点机器用 root 运行：

```bash
bash <(curl -fsSL https://raw.githubusercontent.com/0xUnixIO/pulse/main/scripts/install.sh) node \
  --server=https://<面板地址> --node-id=<节点ID> --token=<令牌>
```

脚本会下载 `pulse-node`、向面板注册（节点本机生成私钥，面板只签证书），把证书和 env 写到 `/etc/pulse`，装好 systemd 服务 `pulse-node`，并等到节点连上面板。

节点证书有效期一年，到期前需要重新注册。

### 升级节点

在节点上不带参数运行：

```bash
bash <(curl -fsSL https://raw.githubusercontent.com/0xUnixIO/pulse/main/scripts/install.sh) node
```

### 节点运维

```bash
pulse-node status | start | stop | restart
pulse-node log            # 跟踪日志
pulse-node version
```

指标在 `127.0.0.1:9101/metrics`（`PULSE_NODE_METRICS_ADDR` 可改，`off` 关闭）。

## 3. 入站和中转

- 在「入站」里给节点加 AnyTLS 或 Shadowsocks 2022 入站，选用户和线路倍率。AnyTLS 走节点的 TLS 入口（默认 443，按域名分流），没有单独端口；Shadowsocks 各占一个端口。
- 中转：在中转节点上加一个 AnyTLS 入站，"中转到落地节点"选落地节点。中转节点不解密，把客户端的 TLS 连同真实 IP 转给落地，由落地认证用户和出站。落地用它端口最小的那个 Shadowsocks 入站接收中转（同一端口照常给直连用户用），所以落地上至少要有一个 Shadowsocks 入站。
- 节点的公网地址（中转连落地、GeoIP 都用它）在节点第一次连上面板时自动填成它的出口 IP，可以在「节点」里改成域名。
- TLS 证书：后台「设置」填好 Cloudflare 令牌，面板用 DNS 验证申请证书并下发给节点，节点上不放令牌。

## 4. 计费口径

用户扣的流量 = 服务器网卡上为这个用户实际收发的字节（上传 + 下载，含包头、重传和握手；走中转时中转那一跳也算）× 线路倍率。后台「用户」和用户页看到的都是这个数。

## 卸载

```bash
bash <(curl -fsSL https://raw.githubusercontent.com/0xUnixIO/pulse/main/scripts/install.sh) uninstall node
bash <(curl -fsSL https://raw.githubusercontent.com/0xUnixIO/pulse/main/scripts/install.sh) uninstall panel
```

加 `--purge` 连配置、证书和数据目录一起删；数据库不会动。
