//! 计费的定时任务：每 5 分钟对照一次 Stripe 订阅状态（启动 30 秒后开始）；每 10 分钟把结账页已过期的订单标成过期。

use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::state::AppState;

pub fn start(app: &AppState, stop: &CancellationToken) {
    let state = app.clone();
    super::every(stop, "sync-stripe", Duration::from_secs(300), Duration::from_secs(30), move || {
        let state = state.clone();
        async move { crate::payment::sync::run(&state).await }
    });
    let state = app.clone();
    super::every(stop, "expire-orders", Duration::from_secs(600), Duration::from_secs(60), move || {
        let state = state.clone();
        async move {
            let n = crate::payment::expire_stale_orders(&state.db).await?;
            if n > 0 {
                tracing::info!(n, "结账页已过期的订单标为过期");
            }
            Ok(())
        }
    });
}
