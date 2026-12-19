//! 节点进程的共享状态：数据面、本地配置、上报进度。

use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use pulse_api::config::NodeConfig;
use pulse_api::report::AccessBatch;
use pulse_api::wire::{ApplyReport, Hello, PROTOCOL, Status, UsageReport};
use pulse_core::{Core, CoreOptions};
use tokio::sync::watch;

use crate::identity::PendingIdentity;
use crate::logs::LogBuffer;
use crate::settings::Settings;
use crate::store::ConfigStore;

/// 每批访问记录的上限。
const ACCESS_BATCH: usize = 1000;

pub struct Node {
    pub settings: Settings,
    pub core: Core,
    pub logs: Arc<LogBuffer>,
    pub identity: PendingIdentity,
    /// 与面板的长连接是否在线（已发出 Hello）。
    pub panel_connected: AtomicBool,
    started_at: u64,
    store: ConfigStore,
    usage_seq: AtomicU64,
    /// 面板已确认写入的访问记录位置，下一批从这里发。
    access_next: AtomicU64,
    apply: Mutex<ApplyState>,
    exit: watch::Sender<Option<u8>>,
}

#[derive(Default)]
struct ApplyState {
    error: Option<String>,
    warnings: Vec<String>,
}

impl Node {
    /// 必须在 tokio 运行时里调用。
    pub fn new(settings: Settings, logs: Arc<LogBuffer>) -> Self {
        let store = ConfigStore::new(&settings.state_dir);
        Self {
            settings,
            core: Core::new(CoreOptions::default()),
            logs,
            identity: PendingIdentity::default(),
            panel_connected: AtomicBool::new(false),
            started_at: now_ms(),
            store,
            usage_seq: AtomicU64::new(0),
            // 访问记录从 1 开始编号；从 0 读会被当成丢了一条
            access_next: AtomicU64::new(1),
            apply: Mutex::default(),
            exit: watch::channel(None).0,
        }
    }

    /// 按本地保存的配置开始服务。
    pub fn restore(&self) {
        match self.store.load() {
            Ok(Some(cfg)) => match self.core.apply(&cfg) {
                Ok(r) => {
                    tracing::info!(revision = r.revision, "已按本地保存的配置开始服务");
                    self.apply.lock().warnings = r.warnings;
                }
                Err(e) => {
                    tracing::error!(revision = cfg.revision, "本地保存的配置无法生效: {e}");
                    self.apply.lock().error = Some(e.to_string());
                }
            },
            Ok(None) => tracing::info!("本地没有配置，等面板下发"),
            Err(e) => tracing::error!("读取本地配置失败: {e}"),
        }
    }

    /// 整体替换配置，成功后保存到本地。失败时原配置继续生效。
    pub fn apply(&self, cfg: &NodeConfig) -> Result<ApplyReport, String> {
        match self.core.apply(cfg) {
            Ok(r) => {
                let mut warnings = r.warnings;
                if let Err(e) = self.store.save(cfg) {
                    tracing::error!("配置已生效但保存失败: {e}");
                    warnings.push(format!("config is live but could not be saved: {e}"));
                }
                for w in &warnings {
                    tracing::warn!(revision = r.revision, "{w}");
                }
                tracing::info!(revision = r.revision, "配置已生效");
                *self.apply.lock() = ApplyState { error: None, warnings: warnings.clone() };
                Ok(ApplyReport { revision: r.revision, warnings })
            }
            Err(e) => {
                let e = e.to_string();
                tracing::error!(revision = cfg.revision, "配置未生效，继续用原配置: {e}");
                self.apply.lock().error = Some(e.clone());
                Err(e)
            }
        }
    }

    pub fn hello(&self) -> Hello {
        Hello {
            protocol: PROTOCOL,
            version: crate::VERSION.to_string(),
            started_at: self.started_at,
            revision: self.core.revision(),
            hostname: hostname(),
            target: format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
        }
    }

    pub fn usage_report(&self) -> UsageReport {
        UsageReport { seq: self.usage_seq.fetch_add(1, Relaxed) + 1, usage: self.core.usage() }
    }

    pub fn status(&self) -> Status {
        let apply = self.apply.lock();
        Status {
            version: crate::VERSION.to_string(),
            started_at: self.started_at,
            revision: self.core.revision(),
            last_apply_error: apply.error.clone(),
            warnings: apply.warnings.clone(),
            connections: self.core.usage().connections,
            listeners: self.core.listeners(),
            certificates: self.core.certificates(),
        }
    }

    /// 下一批待发的访问记录；没有新记录时返回 `None`。
    pub fn access_batch(&self) -> Option<AccessBatch> {
        let batch = self.core.access_records(self.access_next.load(Relaxed), ACCESS_BATCH);
        (!batch.records.is_empty() || batch.missed > 0).then_some(batch)
    }

    pub fn access_acked(&self, next: u64) {
        self.access_next.fetch_max(next, Relaxed);
    }

    /// 让进程以 `code` 退出（自升级后由 systemd 拉起新版本）。
    pub fn request_exit(&self, code: u8) {
        self.exit.send_replace(Some(code));
    }

    pub async fn exit_requested(&self) -> ExitCode {
        let mut rx = self.exit.subscribe();
        loop {
            if let Some(code) = *rx.borrow_and_update() {
                return ExitCode::from(code);
            }
            if rx.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .or_else(|| std::process::Command::new("hostname").output().ok().and_then(|o| String::from_utf8(o.stdout).ok()))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into())
}
