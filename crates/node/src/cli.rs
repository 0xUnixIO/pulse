//! 子命令：注册、版本、systemd 运维。安装脚本（scripts/install.sh）调用 `enroll`。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;

use rcgen::{CertificateParams, DnType, KeyPair};
use serde::{Deserialize, Serialize};

const UNIT: &str = "pulse-node";

pub fn run(cmd: &str, args: &[String]) -> ExitCode {
    let result = match cmd {
        "version" | "--version" | "-V" => {
            println!("{}", crate::VERSION);
            Ok(())
        }
        "help" | "--help" | "-h" => {
            print_usage();
            Ok(())
        }
        "enroll" => enroll(args),
        "log" => log(args),
        "status" | "start" | "stop" | "restart" => systemctl(cmd),
        _ => {
            print_usage();
            Err(format!("未知子命令 {cmd:?}"))
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("错误: {e}");
            ExitCode::FAILURE
        }
    }
}

fn print_usage() {
    println!(
        "用法:
  pulse-node                   启动节点服务
  pulse-node version           显示版本
  pulse-node enroll --server=<URL> --node-id=<ID> --token=<TOKEN>|--token-file=<FILE> --insecure [--out=DIR] [--env-out=FILE]
                               向面板注册，取得节点证书
  pulse-node log [-n 200] [--no-follow]
                               查看日志（默认持续跟踪）
  pulse-node status|start|stop|restart
                               管理 systemd 服务"
    );
}

/// 解析 `--key=value`、`--key value` 和 `--flag`。
fn parse_flags(args: &[String], bools: &[&str]) -> Result<HashMap<String, String>, String> {
    let mut out = HashMap::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let Some(name) = a.strip_prefix("--").or_else(|| a.strip_prefix('-')) else {
            return Err(format!("多余的参数 {a:?}"));
        };
        if let Some((k, v)) = name.split_once('=') {
            out.insert(k.to_string(), v.to_string());
        } else if bools.contains(&name) {
            out.insert(name.to_string(), "true".into());
        } else {
            let v = it.next().ok_or(format!("--{name} 缺少值"))?;
            out.insert(name.to_string(), v.clone());
        }
    }
    Ok(out)
}

fn log(args: &[String]) -> Result<(), String> {
    let flags = parse_flags(args, &["no-follow"])?;
    let lines = flags.get("n").map_or("50", String::as_str);
    let mut cmd = Command::new("journalctl");
    cmd.args(["-u", UNIT, "-n", lines]);
    if !flags.contains_key("no-follow") {
        cmd.arg("-f");
    }
    status_of(cmd.status())
}

fn systemctl(action: &str) -> Result<(), String> {
    status_of(Command::new("systemctl").args([action, UNIT]).status())
}

fn status_of(r: std::io::Result<std::process::ExitStatus>) -> Result<(), String> {
    match r {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("退出状态 {s}")),
        Err(e) => Err(e.to_string()),
    }
}

#[derive(Serialize)]
struct EnrollRequest<'a> {
    node_id: &'a str,
    csr_pem: &'a str,
    enroll_token: &'a str,
}

#[derive(Deserialize)]
struct EnrollResponse {
    cert_pem: String,
    ca_cert_pem: String,
    #[serde(default)]
    link_url: String,
}

fn enroll(args: &[String]) -> Result<(), String> {
    let flags = parse_flags(args, &["insecure"])?;
    let get = |k: &str| flags.get(k).filter(|v| !v.is_empty()).cloned();
    let server = get("server").ok_or("缺少 --server")?;
    let node_id = get("node-id").ok_or("缺少 --node-id")?;
    let out_dir = PathBuf::from(get("out").unwrap_or_else(|| ".".into()));
    let token = match (get("token"), get("token-file")) {
        (Some(t), None) => t,
        (None, Some(f)) if f == "-" => std::io::read_to_string(std::io::stdin()).map_err(|e| e.to_string())?,
        (None, Some(f)) => std::fs::read_to_string(&f).map_err(|e| format!("读取 {f}: {e}"))?,
        _ => return Err("--token 和 --token-file 必须且只能给一个".into()),
    };
    let token = token.trim();
    if token.is_empty() {
        return Err("token 为空".into());
    }
    if !flags.contains_key("insecure") {
        return Err("首次注册必须显式加 --insecure（还不支持证书指纹校验）".into());
    }

    let key = KeyPair::generate().map_err(|e| e.to_string())?;
    let mut params = CertificateParams::default();
    params.distinguished_name.push(DnType::OrganizationName, "pulse-node");
    params.distinguished_name.push(DnType::CommonName, node_id.as_str());
    let csr = params.serialize_request(&key).and_then(|c| c.pem()).map_err(|e| e.to_string())?;
    println!("✔ 已生成 ECDSA P-256 私钥");

    let endpoint = format!("{}/v1/node-enroll", server.trim_end_matches('/'));
    let body = EnrollRequest { node_id: &node_id, csr_pem: &csr, enroll_token: token };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    let resp: EnrollResponse = rt.block_on(async {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .danger_accept_invalid_certs(true)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| e.to_string())?;
        let r = client.post(&endpoint).json(&body).send().await.map_err(|e| format!("请求 {endpoint} 失败: {e}"))?;
        let status = r.status();
        let text = r.text().await.map_err(|e| e.to_string())?;
        if status.is_redirection() {
            return Err(format!("注册地址被重定向（{status}），检查面板前的反向代理（如 Cloudflare Access）是否放行了 /v1/node-enroll"));
        }
        if !status.is_success() {
            return Err(format!("面板拒绝注册（{status}）: {}", error_message(&text)));
        }
        serde_json::from_str(&text)
            .map_err(|e| if text.starts_with('<') { "面板返回了网页而不是 JSON，可能被反向代理拦截".to_string() } else { e.to_string() })
    })?;
    pulse_link::tls::certs_from_pem(resp.cert_pem.as_bytes(), "节点证书").map_err(|e| e.to_string())?;
    pulse_link::tls::certs_from_pem(resp.ca_cert_pem.as_bytes(), "CA 证书").map_err(|e| e.to_string())?;
    println!("✔ 已向 {server} 提交签名请求");

    std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
    // 写进 env 文件的是绝对路径：服务启动时的工作目录不一定是这里
    let out_dir = std::fs::canonicalize(&out_dir).map_err(|e| e.to_string())?;
    let (cert, key_path, ca) = (out_dir.join("node_cert.pem"), out_dir.join("node_key.pem"), out_dir.join("node_ca.pem"));
    crate::store::write_private(&key_path, key.serialize_pem().as_bytes()).map_err(|e| e.to_string())?;
    std::fs::write(&cert, &resp.cert_pem).map_err(|e| e.to_string())?;
    std::fs::write(&ca, &resp.ca_cert_pem).map_err(|e| e.to_string())?;
    for p in [&cert, &key_path, &ca] {
        println!("✔ 已保存 {}", p.display());
    }
    println!("✔ 面板地址: {}", resp.link_url);

    if let Some(env) = get("env-out") {
        let host_port = resp.link_url.trim_start_matches("https://").trim_start_matches("http://");
        let vars = [
            ("PULSE_NODE_ID", node_id.clone()),
            ("PULSE_NODE_CLIENT_CERT_FILE", cert.display().to_string()),
            ("PULSE_NODE_CLIENT_KEY_FILE", key_path.display().to_string()),
            ("PULSE_NODE_PANEL_CA_FILE", ca.display().to_string()),
            ("PULSE_NODE_PANEL_ADDR", host_port.to_string()),
        ];
        upsert_env(Path::new(&env), &vars).map_err(|e| format!("写 {env}: {e}"))?;
        println!("✔ 已写入 {env}");
    }
    Ok(())
}

fn error_message(body: &str) -> String {
    #[derive(Deserialize)]
    struct E {
        error: String,
    }
    serde_json::from_str::<E>(body).map(|e| e.error).unwrap_or_else(|_| body.chars().take(300).collect())
}

/// 更新 env 文件里的这些变量，其他行原样保留。
fn upsert_env(path: &Path, vars: &[(&str, String)]) -> std::io::Result<()> {
    let existing = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let mut lines: Vec<String> = existing.lines().map(str::to_string).collect();
    for (k, v) in vars {
        let entry = format!("{k}={v}");
        match lines.iter_mut().find(|l| l.starts_with(&format!("{k}="))) {
            Some(l) => *l = entry,
            None => lines.push(entry),
        }
    }
    std::fs::write(path, lines.join("\n") + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_like_the_go_cli() {
        let args: Vec<String> = ["--server=https://p:8080", "--node-id", "7", "--insecure", "--token-file=-"].map(String::from).into();
        let f = parse_flags(&args, &["insecure"]).unwrap();
        assert_eq!(f["server"], "https://p:8080");
        assert_eq!(f["node-id"], "7");
        assert_eq!(f["insecure"], "true");
        assert_eq!(f["token-file"], "-");
        assert!(parse_flags(&["stray".into()], &[]).is_err());
        assert!(parse_flags(&["--n".into()], &[]).is_err());
    }

    #[test]
    fn env_file_keeps_other_lines() {
        let path = std::env::temp_dir().join(format!("pulse-node-env-{}", std::process::id()));
        std::fs::write(&path, "PULSE_NODE_ID=7\nPULSE_NODE_PANEL_ADDR=old:1\n# note\n").unwrap();
        upsert_env(&path, &[("PULSE_NODE_PANEL_ADDR", "new:2".into()), ("PULSE_NODE_LINK_URL", "https://new:2".into())]).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "PULSE_NODE_ID=7\nPULSE_NODE_PANEL_ADDR=new:2\n# note\nPULSE_NODE_LINK_URL=https://new:2\n");
        std::fs::remove_file(&path).unwrap();
    }
}
