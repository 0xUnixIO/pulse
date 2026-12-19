# 开发指南

**依赖**：Rust（stable）、Bun、Docker（跑测试用的 PostgreSQL）

## 目录

| 位置 | 内容 |
|---|---|
| [tunnel-proto](https://github.com/0xUnixIO/tunnel-proto)（独立仓库） | AnyTLS、Shadowsocks 2022、UoT 协议 SDK，节点与客户端共用 |
| `crates/core` | 节点的代理内核：入口、账号、计量、中转 |
| `crates/node` | `pulse-node` 程序：注册、连面板、指标 |
| `crates/link` | 面板和节点之间的消息格式与 mTLS |
| `crates/api` | 面板下发给节点的配置结构 |
| `crates/panel` | `pulse-panel` 程序：HTTP 接口、记账、证书、后台任务；数据库迁移在 `crates/panel/migrations` |
| `web/panel` | 管理后台和用户页（React），编译后嵌进 `pulse-panel` |

## 本地运行

```bash
# 测试用数据库
docker run -d --name pulse-dev-pg -e POSTGRES_PASSWORD=pulse -p 55433:5432 postgres:17

# 先编译一次前端（pulse-panel 编译时把 web/panel/dist 嵌进去）
(cd web/panel && bun install && bun run build)

# 面板：:8080，首次打开 http://localhost:8080/panel/ 设置管理员
PULSE_PANEL_ADDR=:8080 \
PULSE_DATABASE_URL=postgres://postgres:pulse@127.0.0.1:55433/postgres \
PULSE_DATA_DIR=./dev-data cargo run -p pulse-panel

# 前端热更新（另开一个终端）：http://localhost:3000，接口代理到 :8080
(cd web/panel && bun run dev)
```

## 本地注册一个节点

```bash
# 1) 面板「节点 → 添加节点」，得到 <ID> 和 <TOKEN>
# 2) 注册：写出证书和 env 文件
cargo run -p pulse-node -- enroll --server=http://localhost:8080 \
  --node-id=<ID> --token=<TOKEN> --insecure \
  --out=./dev-data/node --env-out=./dev-data/node/pulse-node.env
# 3) 启动
set -a; . ./dev-data/node/pulse-node.env; set +a
cargo run -p pulse-node
```

实测流量要读 Linux 内核的每连接计数（TCP_INFO）。在 macOS 上节点能连面板、收配置、转发流量，但 TCP 部分的实测值记为 0。

## 测试和检查

```bash
PULSE_TEST_DATABASE_URL=postgres://postgres:pulse@127.0.0.1:55433/postgres \
  cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
(cd web/panel && bunx tsc --noEmit -p .)
```

每个面板测试建一个临时库，结束时删掉。

## 发布

`Cargo.toml` 里的 `workspace.package.version` 改成新版本，提交后打同名标签：

```bash
git tag v0.2.0 && git push origin v0.2.0
```

GitHub Actions 会跑测试，编出 x86_64 和 aarch64 的静态程序（`pulse-node-<arch>-linux`、`pulse-panel-<arch>-linux` 及 `.sha256`），发到 Release。安装脚本从这里下载。
