//! 启动参数，全部来自环境变量（systemd 从 `/etc/pulse/pulse-panel.env` 读入）。

use std::net::SocketAddr;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Config {
    /// 同一个端口既接面板网页和接口（明文 HTTP），也接节点的长连接（TLS）。
    pub listen: SocketAddr,
    pub database_url: String,
    /// 工单图片等本地文件。
    pub data_dir: PathBuf,
    pub node_ca_cert: PathBuf,
    pub node_ca_key: PathBuf,
    /// 告诉节点面板在哪：注册时返回给节点。
    pub node_link_url: String,
    /// Stripe 密钥；没配时商店不可用。
    /// 给 Grafana 的指标端口，默认只在本机；`off` 关闭。
    pub metrics_listen: Option<SocketAddr>,
    /// 后台首页"流量图表"链接；不配就不显示。
    pub grafana_url: String,
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        Self::from_lookup(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let addr = get("PULSE_PANEL_ADDR").unwrap_or_else(|| ":8080".into());
        // ":8080" 表示所有地址。
        let listen = if let Some(port) = addr.strip_prefix(':') { format!("[::]:{port}") } else { addr.clone() };
        let listen = listen.parse().map_err(|_| format!("PULSE_PANEL_ADDR 不是 ip:port 或 :port: {addr}"))?;
        let path = |k: &str, d: &str| PathBuf::from(get(k).unwrap_or_else(|| d.to_string()));
        Ok(Self {
            listen,
            database_url: get("PULSE_DATABASE_URL").ok_or("缺少 PULSE_DATABASE_URL")?,
            data_dir: path("PULSE_DATA_DIR", "./data"),
            node_ca_cert: path("PULSE_NODE_CA_CERT_FILE", "./node_ca_cert.pem"),
            node_ca_key: path("PULSE_NODE_CA_KEY_FILE", "./node_ca_key.pem"),
            node_link_url: get("PULSE_NODE_LINK_URL").unwrap_or_default(),
            metrics_listen: match get("PULSE_METRICS_ADDR").as_deref() {
                Some("off") => None,
                Some(a) => Some(a.parse().map_err(|_| format!("PULSE_METRICS_ADDR 不是 ip:port: {a}"))?),
                None => Some(SocketAddr::from(([127, 0, 0, 1], 9102))),
            },
            grafana_url: get("PULSE_GRAFANA_URL").unwrap_or_default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_style_listen_address() {
        let c = Config::from_lookup(|k| match k {
            "PULSE_PANEL_ADDR" => Some(":58712".into()),
            "PULSE_DATABASE_URL" => Some("postgres://x".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(c.listen, "[::]:58712".parse().unwrap());
        assert_eq!(c.metrics_listen, Some("127.0.0.1:9102".parse().unwrap()), "指标端口默认只在本机");
        assert!(Config::from_lookup(|_| None).is_err());
    }
}
