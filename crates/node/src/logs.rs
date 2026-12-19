//! 日志：写到标准错误（systemd 收进 journal），同时在内存里留最近一段，供面板查看和跟随。

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::Arc;

use parking_lot::Mutex;
use tokio::sync::broadcast;
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::time::{FormatTime, SystemTime};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, fmt};

const CAPACITY: usize = 5000;

pub struct LogBuffer {
    lines: Mutex<VecDeque<String>>,
    tx: broadcast::Sender<String>,
}

impl LogBuffer {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { lines: Mutex::new(VecDeque::with_capacity(CAPACITY)), tx: broadcast::channel(1024).0 })
    }

    /// 最近 `n` 行，旧的在前。
    pub fn recent(&self, n: usize) -> Vec<String> {
        let lines = self.lines.lock();
        lines.iter().skip(lines.len().saturating_sub(n)).cloned().collect()
    }

    /// 之后的新日志。跟不上时会丢掉一些，接收方收到 `Lagged`。
    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.tx.subscribe()
    }

    fn push(&self, line: String) {
        {
            let mut lines = self.lines.lock();
            if lines.len() == CAPACITY {
                lines.pop_front();
            }
            lines.push_back(line.clone());
        }
        let _ = self.tx.send(line);
    }
}

/// 安装全局日志。级别由 `RUST_LOG` 决定，缺省 info。
pub fn init() -> Arc<LogBuffer> {
    let buf = LogBuffer::new();
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ =
        tracing_subscriber::registry().with(filter).with(fmt::layer().with_writer(std::io::stderr).with_ansi(false)).with(RingLayer(buf.clone())).try_init();
    buf
}

struct RingLayer(Arc<LogBuffer>);

impl<S: Subscriber> Layer<S> for RingLayer {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let meta = event.metadata();
        let mut line = String::with_capacity(128);
        let _ = SystemTime.format_time(&mut Writer::new(&mut line));
        let _ = write!(line, " {:>5} {}:", meta.level(), meta.target());
        let mut v = Fields { line, fields: String::new() };
        event.record(&mut v);
        v.line.push_str(&v.fields);
        self.0.push(v.line);
    }
}

struct Fields {
    line: String,
    fields: String,
}

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            let _ = write!(self.line, " {value}");
        } else {
            let _ = write!(self.fields, " {}={value}", field.name());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.line, " {value:?}");
        } else {
            let _ = write!(self.fields, " {}={value:?}", field.name());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_recent_lines_and_broadcasts() {
        let buf = LogBuffer::new();
        let mut rx = buf.subscribe();
        for i in 0..CAPACITY + 3 {
            buf.push(format!("line {i}"));
        }
        let recent = buf.recent(2);
        assert_eq!(recent, vec![format!("line {}", CAPACITY + 1), format!("line {}", CAPACITY + 2)]);
        assert_eq!(buf.recent(usize::MAX).len(), CAPACITY);
        assert!(matches!(rx.try_recv(), Err(broadcast::error::TryRecvError::Lagged(_))));
    }

    #[test]
    fn formats_events() {
        let buf = LogBuffer::new();
        let subscriber = tracing_subscriber::registry().with(RingLayer(buf.clone()));
        tracing::subscriber::with_default(subscriber, || tracing::warn!(port = 443, "端口被占用"));
        let line = &buf.recent(1)[0];
        assert!(line.ends_with(" WARN pulse_node::logs::tests: 端口被占用 port=443"), "{line}");
    }
}
