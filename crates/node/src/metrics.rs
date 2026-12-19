//! 给监控用的指标（Prometheus 文本格式）：节点状态，以及到上海三网的延迟。
//! 只在本机地址上提供，由机器上的 vmagent 读取后推给 Grafana，不对外开端口。

use std::convert::Infallible;
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::Full;
use hyper::header::{CONTENT_TYPE, HeaderValue};
use hyper::{Method, Response, StatusCode};
use hyper_util::rt::TokioIo;
use parking_lot::Mutex;
use tokio::net::{TcpListener, TcpStream};
use tokio::time::MissedTickBehavior;

use crate::node::Node;

/// 测法与原先的 isp-probe 脚本相同：每分钟向每家测速点建连 5 次，取成功的中位数和失败比例。
const ISPS: [&str; 3] = ["cu", "cm", "ct"];
const PROBE_EVERY: Duration = Duration::from_secs(60);
const PROBES: usize = 5;
const PROBE_TIMEOUT: Duration = Duration::from_millis(950);
const PROBE_GAP: Duration = Duration::from_millis(400);

#[derive(Default)]
pub struct IspLatency {
    samples: Mutex<Vec<IspSample>>,
}

#[derive(Clone, Debug, PartialEq)]
struct IspSample {
    isp: &'static str,
    /// 成功建连耗时的中位数，秒；全部失败时没有。
    rtt: Option<f64>,
    loss: f64,
}

impl IspLatency {
    pub async fn run(self: Arc<Self>) {
        let mut tick = tokio::time::interval(PROBE_EVERY);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let (a, b, c) = tokio::join!(probe(ISPS[0]), probe(ISPS[1]), probe(ISPS[2]));
            *self.samples.lock() = [a, b, c].into_iter().flatten().collect();
        }
    }
}

/// 域名解析失败时返回 `None`，这一家本轮不出数据。
async fn probe(isp: &'static str) -> Option<IspSample> {
    let host = format!("sh-{isp}-v4.ip.zstaticcdn.com:80");
    let addr = tokio::net::lookup_host(&host).await.ok()?.find(SocketAddr::is_ipv4)?;
    let mut rtts = Vec::with_capacity(PROBES);
    for i in 0..PROBES {
        if i > 0 {
            tokio::time::sleep(PROBE_GAP).await;
        }
        let start = Instant::now();
        if let Ok(Ok(_)) = tokio::time::timeout(PROBE_TIMEOUT, TcpStream::connect(addr)).await {
            rtts.push(start.elapsed().as_secs_f64());
        }
    }
    Some(summarize(isp, rtts))
}

fn summarize(isp: &'static str, mut rtts: Vec<f64>) -> IspSample {
    rtts.sort_by(f64::total_cmp);
    let rtt = (!rtts.is_empty()).then(|| rtts[(rtts.len() - 1) / 2]);
    IspSample { isp, rtt, loss: (PROBES - rtts.len()) as f64 / PROBES as f64 }
}

pub async fn serve(addr: SocketAddr, node: Arc<Node>, isp: Arc<IspLatency>) {
    let listener = match TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!(%addr, "指标接口无法监听，监控将拿不到本节点的指标: {e}");
            return;
        }
    };
    tracing::info!(%addr, "指标接口已开启");
    loop {
        let stream = match listener.accept().await {
            Ok((s, _)) => s,
            Err(e) => {
                tracing::warn!("指标接口 accept 失败: {e}");
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        let (node, isp) = (node.clone(), isp.clone());
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                let body = (req.method() == Method::GET && req.uri().path() == "/metrics").then(|| render(&node, &isp));
                async move { Ok::<_, Infallible>(respond(body)) }
            });
            let _ = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(stream), svc).await;
        });
    }
}

fn respond(body: Option<String>) -> Response<Full<Bytes>> {
    match body {
        Some(b) => {
            let mut r = Response::new(Full::new(Bytes::from(b)));
            r.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"));
            r
        }
        None => {
            let mut r = Response::new(Full::new(Bytes::new()));
            *r.status_mut() = StatusCode::NOT_FOUND;
            r
        }
    }
}

fn render(node: &Node, isp: &IspLatency) -> String {
    let status = node.status();
    let usage = node.core.usage();
    let identity_expiry = std::fs::read(&node.settings.cert_file)
        .ok()
        .and_then(|pem| pulse_link::tls::certs_from_pem(&pem, "节点证书").ok())
        .and_then(|certs| certs.first().and_then(pulse_link::tls::not_after));
    let samples = isp.samples.lock().clone();

    let mut m = Metrics::default();
    m.gauge("pulse_node_info", "节点程序版本", &[("version", &status.version)], 1.0);
    m.gauge("pulse_node_start_time_seconds", "节点程序启动时间", &[], status.started_at as f64 / 1000.0);
    m.gauge("pulse_panel_connected", "与面板的长连接是否在线", &[], f64::from(u8::from(node.panel_connected.load(Relaxed))));
    m.gauge("pulse_config_revision", "当前生效的配置版本", &[], status.revision as f64);
    m.gauge("pulse_config_apply_failed", "最近一次下发的配置是否没能生效（旧配置仍在服务）", &[], f64::from(u8::from(status.last_apply_error.is_some())));
    m.gauge("pulse_connections", "当前打开的入站连接数", &[], status.connections as f64);
    m.counter("pulse_access_records_dropped_total", "来不及上报而丢掉的访问记录", &[], usage.dropped_access_records as f64);
    for l in &status.listeners {
        let port = l.port.to_string();
        m.gauge("pulse_listener_connections", "各端口当前打开的连接数", &[("tag", &l.tag), ("port", &port)], l.connections as f64);
    }
    // 代理里传的数据与它在网卡上占的字节，Grafana 拿后者对照网卡计数核对计量。
    let payload_user: u64 = usage.accounts.iter().map(|a| a.up + a.down).sum();
    let payload_line: u64 = usage.listeners.iter().map(|l| l.up + l.down).sum();
    m.counter("pulse_payload_bytes_total", "代理传送的数据字节（不含包头和封装）", &[("kind", "user")], payload_user as f64);
    m.counter("pulse_payload_bytes_total", "代理传送的数据字节（不含包头和封装）", &[("kind", "line")], payload_line as f64);
    if usage.nic_measured {
        let user = usage.accounts.iter().fold((0u64, 0u64), |(rx, tx), a| (rx + a.nic.rx, tx + a.nic.tx));
        let line = usage.lines.iter().fold((0u64, 0u64), |(rx, tx), l| (rx + l.nic.rx, tx + l.nic.tx));
        let other = (usage.other_nic.rx, usage.other_nic.tx);
        for (kind, (rx, tx)) in [("user", user), ("line", line), ("other", other)] {
            m.counter("pulse_nic_bytes_total", "代理连接在网卡上收发的字节（含包头、重传）", &[("kind", kind), ("dir", "rx")], rx as f64);
            m.counter("pulse_nic_bytes_total", "代理连接在网卡上收发的字节（含包头、重传）", &[("kind", kind), ("dir", "tx")], tx as f64);
        }
    }
    let bursts = node.core.bursts();
    for b in &bursts {
        m.gauge("pulse_user_burst_limit_bytes", "用户在这条线路上的高速额度", &[("user", &b.user), ("inbound", &b.inbound)], b.limit as f64);
    }
    for b in &bursts {
        m.gauge("pulse_user_burst_left_bytes", "高速额度此刻还剩多少，0 表示正在被降速", &[("user", &b.user), ("inbound", &b.inbound)], b.left as f64);
    }
    if let Some(t) = identity_expiry {
        m.gauge("pulse_identity_cert_expiry_timestamp_seconds", "节点连面板用的证书到期时间", &[], t as f64);
    }
    for s in &samples {
        m.gauge("isp_loss_ratio", "到上海三网测速点的建连失败比例", &[("isp", s.isp)], s.loss);
    }
    for s in &samples {
        if let Some(rtt) = s.rtt {
            m.gauge("isp_rtt_seconds", "到上海三网测速点的建连耗时中位数", &[("isp", s.isp)], rtt);
        }
    }
    m.out
}

/// 同名指标必须连续输出，只在第一次出现时写 HELP/TYPE。
#[derive(Default)]
struct Metrics {
    out: String,
    last: &'static str,
}

impl Metrics {
    fn gauge(&mut self, name: &'static str, help: &str, labels: &[(&str, &str)], v: f64) {
        self.sample(name, "gauge", help, labels, v);
    }

    fn counter(&mut self, name: &'static str, help: &str, labels: &[(&str, &str)], v: f64) {
        self.sample(name, "counter", help, labels, v);
    }

    fn sample(&mut self, name: &'static str, kind: &str, help: &str, labels: &[(&str, &str)], v: f64) {
        if self.last != name {
            let _ = writeln!(self.out, "# HELP {name} {help}\n# TYPE {name} {kind}");
            self.last = name;
        }
        self.out.push_str(name);
        if !labels.is_empty() {
            self.out.push('{');
            for (i, (k, val)) in labels.iter().enumerate() {
                if i > 0 {
                    self.out.push(',');
                }
                let _ = write!(self.out, "{k}=\"{}\"", escape(val));
            }
            self.out.push('}');
        }
        let _ = writeln!(self.out, " {v}");
    }
}

fn escape(v: &str) -> String {
    v.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_and_loss_like_the_old_script() {
        assert_eq!(summarize("cu", vec![0.3, 0.1, 0.2, 0.5, 0.4]), IspSample { isp: "cu", rtt: Some(0.3), loss: 0.0 });
        assert_eq!(summarize("cm", vec![0.4, 0.1, 0.3, 0.2]), IspSample { isp: "cm", rtt: Some(0.2), loss: 0.2 });
        assert_eq!(summarize("ct", vec![]), IspSample { isp: "ct", rtt: None, loss: 1.0 });
    }

    #[test]
    fn text_format() {
        let mut m = Metrics::default();
        m.gauge("a", "h", &[("tag", "x\"y")], 1.0);
        m.gauge("a", "h", &[("tag", "z")], 0.25);
        m.counter("b", "h2", &[], 3.0);
        assert_eq!(m.out, "# HELP a h\n# TYPE a gauge\na{tag=\"x\\\"y\"} 1\na{tag=\"z\"} 0.25\n# HELP b h2\n# TYPE b counter\nb 3\n");
    }
}
