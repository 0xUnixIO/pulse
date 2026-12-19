//! 启动参数，全部来自环境变量（systemd 从 `/etc/pulse/pulse-node.env` 读入）。

use std::net::SocketAddr;
use std::path::PathBuf;

/// 指标接口的缺省地址：只在本机，由机器上的 vmagent 读取后推给 Grafana。
const METRICS_ADDR: &str = "127.0.0.1:9101";

pub struct Settings {
    pub node_id: String,
    /// 面板的 `host:port`。
    pub panel_addr: String,
    /// TLS 握手里的服务器名。只认 CA，不核对它，缺省取 `panel_addr` 的主机部分。
    pub panel_name: String,
    pub cert_file: PathBuf,
    pub key_file: PathBuf,
    pub ca_file: PathBuf,
    /// 保存配置等本地状态的目录：私钥所在目录。
    pub state_dir: PathBuf,
    /// 指标接口地址，`PULSE_NODE_METRICS_ADDR=off` 时关闭。
    pub metrics_addr: Option<SocketAddr>,
}

impl Settings {
    pub fn from_env() -> Result<Self, String> {
        Self::from_lookup(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
    }

    fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let node_id = get("PULSE_NODE_ID").ok_or("缺少 PULSE_NODE_ID，先运行 pulse-node enroll")?;
        let panel_addr = get("PULSE_NODE_PANEL_ADDR").ok_or("缺少 PULSE_NODE_PANEL_ADDR（面板的 host:port）")?;
        let host = match panel_addr.rsplit_once(':') {
            Some((h, p)) if !h.is_empty() && p.parse::<u16>().is_ok() => h.trim_start_matches('[').trim_end_matches(']'),
            _ => return Err(format!("PULSE_NODE_PANEL_ADDR 不是 host:port: {panel_addr}")),
        };
        let panel_name = get("PULSE_NODE_PANEL_NAME").unwrap_or_else(|| host.to_string());
        let path = |k: &str, d: &str| PathBuf::from(get(k).unwrap_or_else(|| d.to_string()));
        let key_file = path("PULSE_NODE_CLIENT_KEY_FILE", "./node_key.pem");
        let state_dir = match key_file.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let metrics_addr = match get("PULSE_NODE_METRICS_ADDR").as_deref() {
            Some("off") => None,
            Some(a) => Some(a.parse().map_err(|_| format!("PULSE_NODE_METRICS_ADDR 不是 ip:port 或 off: {a}"))?),
            None => METRICS_ADDR.parse().ok(),
        };
        Ok(Self {
            node_id,
            panel_addr,
            panel_name,
            cert_file: path("PULSE_NODE_CLIENT_CERT_FILE", "./node_cert.pem"),
            key_file,
            ca_file: path("PULSE_NODE_PANEL_CA_FILE", "./node_ca.pem"),
            state_dir,
            metrics_addr,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn parse(vars: &[(&str, &str)]) -> Result<Settings, String> {
        let m: HashMap<String, String> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Settings::from_lookup(|k| m.get(k).cloned())
    }

    #[test]
    fn same_variables_as_the_old_node() {
        let s = parse(&[
            ("PULSE_NODE_ID", "164773929058045952"),
            ("PULSE_NODE_PANEL_ADDR", "198.51.100.10:58712"),
            ("PULSE_NODE_CLIENT_KEY_FILE", "/var/lib/pulse/node_key.pem"),
        ])
        .unwrap();
        assert_eq!(s.panel_name, "198.51.100.10");
        assert_eq!(s.metrics_addr, Some("127.0.0.1:9101".parse().unwrap()));
        let off = parse(&[("PULSE_NODE_ID", "1"), ("PULSE_NODE_PANEL_ADDR", "p:1"), ("PULSE_NODE_METRICS_ADDR", "off")]);
        assert_eq!(off.unwrap().metrics_addr, None);
        assert!(parse(&[("PULSE_NODE_ID", "1"), ("PULSE_NODE_PANEL_ADDR", "p:1"), ("PULSE_NODE_METRICS_ADDR", "9101")]).is_err());
        assert_eq!(s.state_dir, PathBuf::from("/var/lib/pulse"));
        assert_eq!(s.cert_file, PathBuf::from("./node_cert.pem"));

        let s = parse(&[("PULSE_NODE_ID", "1"), ("PULSE_NODE_PANEL_ADDR", "[2001:db8::1]:443")]).unwrap();
        assert_eq!((s.panel_name.as_str(), s.state_dir.to_str()), ("2001:db8::1", Some(".")));

        assert!(parse(&[("PULSE_NODE_ID", "1")]).is_err());
        assert!(parse(&[("PULSE_NODE_ID", "1"), ("PULSE_NODE_PANEL_ADDR", "no-port")]).is_err());
    }
}
