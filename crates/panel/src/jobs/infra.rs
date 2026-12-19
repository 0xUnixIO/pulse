//! 节点相关的定时任务：清理过期的安装令牌。

use std::time::Duration;

use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use crate::state::AppState;

/// 登记本模块的定时任务（用 [`super::every`]）。
pub fn start(state: &AppState, stop: &CancellationToken) {
    let db = state.db.clone();
    super::every(stop, "cleanup-enroll-tokens", Duration::from_secs(3600), Duration::from_secs(60), move || {
        let db = db.clone();
        async move {
            cleanup_enroll_tokens(&db).await?;
            Ok(())
        }
    });
}

/// 删除过期满 24 小时的安装令牌；刚过期的留着，节点安装失败时便于排查。返回删除条数。
pub async fn cleanup_enroll_tokens(db: &PgPool) -> sqlx::Result<u64> {
    let r = sqlx::query("DELETE FROM enroll_tokens WHERE expires_at < NOW() - INTERVAL '24 hours'").execute(db).await?;
    Ok(r.rows_affected())
}
