#!/usr/bin/env bash
# Pulse 安装脚本：从 GitHub Release 下载程序，装成 systemd 服务。
#
# 面板"添加节点"生成的命令就是调用它：
#   bash <(curl -fsSL https://raw.githubusercontent.com/0xUnixIO/pulse/main/scripts/install.sh) node \
#     --server=https://<面板地址> --node-id=<节点ID> --token=<注册令牌>
set -euo pipefail

REPO="${PULSE_REPO:-0xUnixIO/pulse}"
# 放程序文件的目录 URL。不填就用 GitHub Release；测试或走镜像时可以指定。
RELEASE_BASE="${PULSE_RELEASE_BASE:-}"

BIN_DIR=/usr/local/bin
ETC_DIR=/etc/pulse
WORK_DIR=/var/lib/pulse
UNIT_DIR=/etc/systemd/system
TMP_DIR=""
trap '[ -z "$TMP_DIR" ] || rm -rf "$TMP_DIR"' EXIT

usage() {
  cat <<'EOF'
用法:
  install.sh node --server=<URL> --node-id=<ID> (--token=<TOKEN> | --token-file=<FILE|->) [--version=vX.Y.Z]
      安装节点并向面板注册。已经注册过的机器不带参数运行就是升级（只换程序并重启）。
  install.sh panel [--database-url=<postgres://...>] [--listen=:8080] [--version=vX.Y.Z]
      安装或升级面板。首次安装要给一个现成的 PostgreSQL 地址。
  install.sh uninstall node|panel [--purge]
      停掉并删除服务和程序；--purge 连配置、证书和数据目录一起删（数据库不动）。

环境变量:
  PULSE_RELEASE_BASE  放 pulse-node-<arch>-linux 等文件的目录 URL，默认 GitHub Release
  PULSE_REPO          GitHub 仓库，默认 0xUnixIO/pulse
EOF
}

die() { echo "错误: $*" >&2; exit 1; }
say() { echo "→ $*"; }

need_root() { [ "$(id -u)" = 0 ] || die "请用 root 运行"; }
need_cmd() { command -v "$1" >/dev/null 2>&1 || die "缺少命令 $1"; }
need_systemd() { command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ] || die "需要 systemd"; }

arch() {
  case "$(uname -m)" in
    x86_64 | amd64) echo x86_64 ;;
    aarch64 | arm64) echo aarch64 ;;
    *) die "不支持的架构 $(uname -m)（只有 x86_64 和 aarch64）" ;;
  esac
}

# 下载 <程序>-<架构>-linux 并按同名 .sha256 校验，装到 $BIN_DIR。
fetch_and_install() {
  local bin=$1 version=$2 base asset tmp
  asset="$bin-$(arch)-linux"
  TMP_DIR=$(mktemp -d)
  tmp=$TMP_DIR
  if [ -n "$RELEASE_BASE" ]; then
    base="${RELEASE_BASE%/}"
  elif [ "$version" = latest ]; then
    base="https://github.com/$REPO/releases/latest/download"
  else
    base="https://github.com/$REPO/releases/download/$version"
  fi
  say "下载 $base/$asset"
  curl -fsSL --connect-timeout 30 --retry 3 -o "$tmp/$asset" "$base/$asset" || die "下载 $asset 失败"
  curl -fsSL --connect-timeout 30 --retry 3 -o "$tmp/$asset.sha256" "$base/$asset.sha256" || die "下载 $asset.sha256 失败"
  (cd "$tmp" && sha256sum -c --quiet "$asset.sha256") || die "$asset 校验失败"
  chmod 755 "$tmp/$asset"
  "$tmp/$asset" version >/dev/null || die "$asset 在这台机器上跑不起来"
  install -m 755 "$tmp/$asset" "$BIN_DIR/$bin.new"
  mv -f "$BIN_DIR/$bin.new" "$BIN_DIR/$bin"
  say "已安装 $BIN_DIR/$bin $("$BIN_DIR/$bin" version)"
}

write_unit() {
  local name=$1 desc=$2 envfile=$3
  cat >"$UNIT_DIR/$name.service" <<EOF
[Unit]
Description=$desc
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
EnvironmentFile=$envfile
ExecStart=$BIN_DIR/$name
WorkingDirectory=$WORK_DIR
Restart=always
RestartSec=3
TimeoutStopSec=15
User=root

[Install]
WantedBy=multi-user.target
EOF
  systemctl daemon-reload
  systemctl enable "$name" >/dev/null 2>&1
}

# 读 --key=value / --key value / --flag
declare -A ARGS=()
parse_args() {
  while [ $# -gt 0 ]; do
    case "$1" in
      --*=*) ARGS["${1%%=*}"]="${1#*=}" ;;
      --purge | --help) ARGS["$1"]=1 ;;
      --*) [ $# -ge 2 ] || die "$1 缺少值"; ARGS["$1"]="$2"; shift ;;
      *) die "多余的参数 $1" ;;
    esac
    shift
  done
}
arg() { echo "${ARGS[--$1]:-}"; }

install_node() {
  local env="$ETC_DIR/pulse-node.env" server node_id token token_file version
  server=$(arg server); node_id=$(arg node-id); token=$(arg token); token_file=$(arg token-file)
  version=$(arg version); version=${version:-latest}

  if [ -z "$server$node_id$token$token_file" ]; then
    grep -q '^PULSE_NODE_ID=' "$env" 2>/dev/null || die "这台机器还没注册：需要 --server、--node-id 和 --token（在面板“添加节点”里生成）"
    say "已注册过，只升级程序"
    fetch_and_install pulse-node "$version"
    systemctl restart pulse-node
    wait_node_connected
    return
  fi
  [ -n "$server" ] && [ -n "$node_id" ] || die "需要 --server 和 --node-id"
  [ -n "$token" ] || [ -n "$token_file" ] || die "需要 --token 或 --token-file"

  fetch_and_install pulse-node "$version"
  install -d -m 700 "$ETC_DIR"
  install -d -m 755 "$WORK_DIR"
  # 令牌走标准输入，不出现在进程列表里
  if [ -n "$token" ]; then
    printf '%s' "$token" | "$BIN_DIR/pulse-node" enroll --server="$server" --node-id="$node_id" --token-file=- --insecure --out="$ETC_DIR" --env-out="$env"
  elif [ "$token_file" = - ]; then
    "$BIN_DIR/pulse-node" enroll --server="$server" --node-id="$node_id" --token-file=- --insecure --out="$ETC_DIR" --env-out="$env"
  else
    "$BIN_DIR/pulse-node" enroll --server="$server" --node-id="$node_id" --token-file="$token_file" --insecure --out="$ETC_DIR" --env-out="$env"
  fi
  chmod 600 "$env"
  write_unit pulse-node "Pulse Node" "$env"
  systemctl restart pulse-node
  wait_node_connected
}

wait_node_connected() {
  local since=$(($(date +%s) - 2))
  for _ in $(seq 30); do
    if journalctl -u pulse-node --since "@$since" --no-pager -q 2>/dev/null | grep -q "已连上面板"; then
      say "节点已连上面板。看日志：pulse-node log"
      return
    fi
    sleep 1
  done
  journalctl -u pulse-node --since "@$since" --no-pager -q | tail -20 >&2
  die "30 秒内没连上面板，看上面的日志"
}

install_panel() {
  local env="$ETC_DIR/pulse-panel.env" version db listen port
  version=$(arg version); version=${version:-latest}
  db=$(arg database-url); listen=$(arg listen); listen=${listen:-:8080}

  if [ ! -f "$env" ]; then
    [ -n "$db" ] || die "首次安装需要 --database-url=postgres://用户:密码@主机:端口/库名（PostgreSQL 14 以上）"
    install -d -m 700 "$ETC_DIR"
    install -d -m 755 "$WORK_DIR" "$WORK_DIR/data"
    umask 077
    cat >"$env" <<EOF
PULSE_PANEL_ADDR=$listen
PULSE_DATABASE_URL=$db
PULSE_DATA_DIR=$WORK_DIR/data
PULSE_NODE_CA_CERT_FILE=$WORK_DIR/node_ca_cert.pem
PULSE_NODE_CA_KEY_FILE=$WORK_DIR/node_ca_key.pem
EOF
    say "已写入 $env"
  elif [ -n "$db" ]; then
    die "$env 已存在；要换数据库请直接改这个文件"
  fi

  fetch_and_install pulse-panel "$version"
  write_unit pulse-panel "Pulse Panel" "$env"
  systemctl restart pulse-panel
  port=$(grep '^PULSE_PANEL_ADDR=' "$env" | cut -d= -f2 | sed 's/.*://')
  for _ in $(seq 30); do
    # 有 HTTP 回应就算起来了（不看状态码：页面是否就绪和服务是否在听是两回事）
    if [ "$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$port/panel/")" != 000 ]; then
      say "面板已启动：http://<本机地址>:$port/panel/ （首次打开时设置管理员）"
      return
    fi
    sleep 1
  done
  journalctl -u pulse-panel --no-pager -q -n 20 >&2
  die "面板 30 秒内没起来，看上面的日志"
}

uninstall() {
  local what=${1:-}
  case "$what" in node | panel) ;; *) die "uninstall 后面跟 node 或 panel" ;; esac
  local name="pulse-$what"
  systemctl disable --now "$name" >/dev/null 2>&1 || true
  rm -f "$UNIT_DIR/$name.service" "$BIN_DIR/$name"
  systemctl daemon-reload
  if [ "$(arg purge)" = 1 ]; then
    if [ "$what" = node ]; then
      rm -f "$ETC_DIR/pulse-node.env" "$ETC_DIR/node_cert.pem" "$ETC_DIR/node_key.pem" "$ETC_DIR/node_ca.pem" "$ETC_DIR/node-config.json"
    else
      rm -rf "$ETC_DIR/pulse-panel.env" "$WORK_DIR/data" "$WORK_DIR/node_ca_cert.pem" "$WORK_DIR/node_ca_key.pem"
    fi
    rmdir "$ETC_DIR" "$WORK_DIR" 2>/dev/null || true
  fi
  say "已卸载 $name"
}

main() {
  local cmd=${1:-}
  [ $# -gt 0 ] && shift
  case "$cmd" in
    node | panel)
      parse_args "$@"
      [ "$(arg help)" = 1 ] && { usage; exit 0; }
      need_root; need_systemd; need_cmd curl; need_cmd sha256sum
      "install_$cmd"
      ;;
    uninstall)
      local what=${1:-}
      [ $# -gt 0 ] && shift
      parse_args "$@"
      need_root; need_systemd
      uninstall "$what"
      ;;
    -h | --help | help | "") usage ;;
    *) usage; exit 1 ;;
  esac
}

main "$@"
