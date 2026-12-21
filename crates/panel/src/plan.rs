//! 不改任何东西，按库里的数据列出每个节点会收到的配置：监听端口、分流、用户数、要哪些证书、有什么问题。
//! 切换前核对用（`pulse-panel plan`），不含任何密钥。

use std::fmt::Write;

use chrono::Utc;
use pulse_api::config::{Action, ListenerKind, NodeConfig};

use crate::nodecfg::{self, Snapshot};

pub fn render(snap: &Snapshot) -> String {
    let mut out = String::new();
    let now = Utc::now();
    let mut nodes: Vec<_> = snap.nodes.iter().collect();
    nodes.sort_by(|a, b| a.name.cmp(&b.name));
    for node in nodes {
        let _ = writeln!(out, "== {} ({}){}", node.name, node.id, if node.disabled { "  [已停用，不下发]" } else { "" });
        let Some(built) = nodecfg::build(snap, &node.id, now) else { continue };
        describe(&mut out, &built.config);
        let missing: Vec<&String> = built.tls_names.iter().filter(|n| !snap.certs.contains_key(*n)).collect();
        let _ = writeln!(out, "   证书: 需要 {} 个，缺 {} 个{}", built.tls_names.len(), missing.len(), list(&missing));
        for w in &built.warnings {
            let _ = writeln!(out, "   ! {w}");
        }
        out.push('\n');
    }
    out
}

fn list(names: &[&String]) -> String {
    if names.is_empty() { String::new() } else { format!("（{}）", names.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")) }
}

fn action(a: &Action) -> String {
    match a {
        Action::Anytls { inbound } => format!("AnyTLS {inbound}"),
        Action::Nyx { inbound } => format!("Nyx {inbound}"),
        Action::Passthrough(u) => format!("原样转发 → {}{}", u.upstream, if u.proxy_protocol { "（带 PROXY 头）" } else { "" }),
        Action::Http { upstream } => format!("HTTP 反代 → {upstream}"),
    }
}

fn describe(out: &mut String, cfg: &NodeConfig) {
    for l in &cfg.listeners {
        let trusted = if l.trusted_proxies.is_empty() {
            String::new()
        } else {
            format!("  信任 PROXY 头来源: {}", l.trusted_proxies.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "))
        };
        match &l.kind {
            ListenerKind::Tls { routes, default } => {
                let _ = writeln!(out, "   :{} TLS 入口 [{}]{trusted}", l.port, l.tag);
                for r in routes {
                    let _ = writeln!(out, "      {} → {}", r.sni.join(", "), action(&r.action));
                }
                if let Some(d) = default {
                    let _ = writeln!(out, "      （其他） → {}", action(d));
                }
            }
            ListenerKind::Shadowsocks { inbound, relayed } => {
                let _ = writeln!(out, "   :{} Shadowsocks {inbound}{trusted}", l.port);
                for r in relayed {
                    let _ = writeln!(out, "      中转来的 TLS {} → {}", r.sni.join(", "), action(&r.action));
                }
            }
            ListenerKind::Tsubasa { inbound } => {
                let _ = writeln!(out, "   :{} Tsubasa UDP {inbound}", l.port);
            }
            ListenerKind::Forward(u) => {
                let _ = writeln!(out, "   :{} 整端口转发 → {}{trusted}", l.port, u.upstream);
            }
        }
    }
    for ib in &cfg.inbounds {
        let users = cfg.users.iter().filter(|u| u.access.iter().any(|a| a.inbound == ib.tag)).count();
        let _ = writeln!(out, "   入站 {}: {} 个用户，计费权重 {}", ib.tag, users, ib.weight);
    }
}
