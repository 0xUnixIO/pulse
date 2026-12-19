//! 定时任务：访问审计日志与节点日流量的保留期清理、GeoIP 库每周更新、数据库定时备份。

use std::time::Duration;

use chrono::Utc;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use super::every;
use crate::model::settings;
use crate::state::AppState;

/// 访问审计日志只留一天（与审计页面最长的查询范围一致）。
pub const ACCESS_LOG_RETENTION: chrono::TimeDelta = chrono::TimeDelta::hours(24);

const HOUR: Duration = Duration::from_secs(3600);
const DAY: Duration = Duration::from_secs(24 * 3600);

pub fn start(state: &AppState, stop: &CancellationToken) {
    let s = state.clone();
    every(stop, "cleanup-accesslogs", HOUR, Duration::from_secs(60), move || {
        let s = s.clone();
        async move {
            cleanup_access_logs(&s.db).await?;
            Ok(())
        }
    });
    let s = state.clone();
    every(stop, "geoip-update", DAY, Duration::from_secs(2 * 60), move || {
        let s = s.clone();
        async move { update_geoip(&s).await.map_err(Into::into) }
    });
    let s = state.clone();
    every(stop, "backup-db", Duration::from_secs(5 * 60), Duration::from_secs(60), move || {
        let s = s.clone();
        async move { scheduled_backup(&s.db).await.map_err(Into::into) }
    });
}

/// 删掉超过保留期的访问审计日志（按 created_at 索引删），返回删除条数。
pub async fn cleanup_access_logs(db: &PgPool) -> sqlx::Result<u64> {
    let cutoff = Utc::now() - ACCESS_LOG_RETENTION;
    Ok(sqlx::query("DELETE FROM access_logs WHERE created_at < $1").bind(cutoff).execute(db).await?.rows_affected())
}

/// 配置了 License Key 时每周重新下载一次；库没加载（比如数据目录丢了）时不等满一周。
async fn update_geoip(state: &AppState) -> Result<(), String> {
    use crate::geoip::keys;
    let key = settings::get_or_empty(&state.db, keys::LICENSE_KEY).await.map_err(|e| e.to_string())?;
    if key.is_empty() {
        return Ok(());
    }
    let last = settings::get_or_empty(&state.db, keys::LAST_DOWNLOAD).await.map_err(|e| e.to_string())?;
    let fresh = crate::time::parse(&last).is_some_and(|t| Utc::now() - t < chrono::TimeDelta::days(7));
    if fresh && state.geoip.ready() {
        return Ok(());
    }
    state.geoip.update(&state.db, &key).await.map_err(|e| format!("GeoIP 每周更新: {e}"))
}

/// 每 5 分钟看一次：设置了备份间隔、且距上次成功备份已满间隔时备份。
async fn scheduled_backup(db: &PgPool) -> Result<(), String> {
    let hours: i64 = settings::get_or_empty(db, crate::backup::keys::INTERVAL_HOURS).await.map_err(|e| e.to_string())?.trim().parse().unwrap_or(0);
    if hours <= 0 {
        return Ok(());
    }
    let last = settings::get_or_empty(db, crate::backup::keys::LAST_AT).await.map_err(|e| e.to_string())?;
    if !backup_due(crate::time::parse(&last), hours, Utc::now()) {
        return Ok(());
    }
    crate::backup::run(db).await.map(drop)
}

fn backup_due(last: Option<chrono::DateTime<Utc>>, hours: i64, now: chrono::DateTime<Utc>) -> bool {
    last.is_none_or(|t| now - t >= chrono::TimeDelta::hours(hours))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_interval() {
        let now = crate::time::parse("2026-12-18T12:00:00Z").unwrap();
        assert!(backup_due(None, 24, now));
        assert!(!backup_due(crate::time::parse("2026-12-18T00:00:01Z"), 12, now));
        assert!(backup_due(crate::time::parse("2026-12-18T00:00:00Z"), 12, now));
    }
}
