//! 定时任务。各模块的任务在对应文件里，由各自的 `start` 登记；[`start`] 在面板启动时调用一次。

pub mod billing;
pub mod certs;
pub mod content;
pub mod infra;
pub mod users;

use std::future::Future;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::state::AppState;

pub fn start(state: &AppState, stop: &CancellationToken) {
    billing::start(state, stop);
    certs::start(state, stop);
    content::start(state, stop);
    infra::start(state, stop);
    users::start(state, stop);
}

pub type JobResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

/// 周期任务：先等 `initial_delay`，之后每 `interval` 跑一次（上一轮跑完才开始计时）。
/// 出错只记日志，下一轮照常；`stop` 取消后退出。
pub fn every<F, Fut>(stop: &CancellationToken, name: &'static str, interval: Duration, initial_delay: Duration, mut f: F)
where
    F: FnMut() -> Fut + Send + 'static,
    Fut: Future<Output = JobResult> + Send,
{
    let stop = stop.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = stop.cancelled() => return,
            _ = tokio::time::sleep(initial_delay) => {}
        }
        loop {
            if let Err(e) = f().await {
                tracing::warn!(job = name, "定时任务失败: {e}");
            }
            tokio::select! {
                _ = stop.cancelled() => return,
                _ = tokio::time::sleep(interval) => {}
            }
        }
    });
}
