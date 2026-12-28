//! 数据库连接和表结构迁移。
//!
//! 线上库最早由 Go 面板建好，迁移版本到 7。空库先建出同样的基础表（`migrations/base.sql`），
//! 再依次执行 Rust 面板的迁移；105 删掉了 Go 留下、不再使用的表和列，之后不能再回到 Go 面板。

use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

/// Go 面板最后一个迁移版本。
const GO_VERSION: i32 = 7;

/// Rust 面板的迁移，从 100 起编号，与 Go 的版本号分开。
const MIGRATIONS: &[(i32, &str, &str)] = &[
    (100, "节点长连接", include_str!("../migrations/100_node_link.sql")),
    (101, "网卡实测流量", include_str!("../migrations/101_nic_usage.sql")),
    (102, "中转实测分摊", include_str!("../migrations/102_nic_recent.sql")),
    (103, "用量账本合并", include_str!("../migrations/103_usage_daily.sql")),
    (104, "已用流量只认账本", include_str!("../migrations/104_ledger_only.sql")),
    (105, "清理 Go 遗留", include_str!("../migrations/105_drop_go_leftovers.sql")),
    (106, "中转指向落地节点、外键、去掉剩余遗留", include_str!("../migrations/106_relay_to_node.sql")),
    (107, "机器价格", include_str!("../migrations/107_node_price.sql")),
    (108, "入站每用户限速", include_str!("../migrations/108_inbound_user_speed.sql")),
    (109, "入站每用户高速额度", include_str!("../migrations/109_inbound_user_burst.sql")),
    (110, "Stripe 只用正式环境", include_str!("../migrations/110_stripe_live_only.sql")),
    (111, "入站外部转发出口", include_str!("../migrations/111_inbound_forwarders.sql")),
    (112, "Tsubasa 入站的伪装网站", include_str!("../migrations/112_inbound_site.sql")),
    (113, "付费流量按期发放", include_str!("../migrations/113_user_periods.sql")),
];

pub async fn connect(url: &str) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new().max_connections(16).acquire_timeout(std::time::Duration::from_secs(10)).connect(url).await
}

pub async fn migrate(pool: &PgPool) -> Result<(), String> {
    let e = |what: &str| {
        let what = what.to_string();
        move |err: sqlx::Error| format!("{what}: {err}")
    };
    // 同一条多语句查询是一个隐式事务，SET LOCAL 只压低这一次的提示级别：表已存在时不在每次启动的日志里留一条 NOTICE
    sqlx::raw_sql("SET LOCAL client_min_messages = warning; CREATE TABLE IF NOT EXISTS schema_migrations (version INTEGER PRIMARY KEY, applied_at TIMESTAMPTZ NOT NULL DEFAULT NOW())")
        .execute(pool)
        .await
        .map_err(e("建 schema_migrations"))?;
    let current: Option<i32> = sqlx::query_scalar("SELECT MAX(version) FROM schema_migrations").fetch_one(pool).await.map_err(e("读迁移版本"))?;
    match current {
        None => {
            let has_users: bool = sqlx::query_scalar("SELECT to_regclass('public.users') IS NOT NULL").fetch_one(pool).await.map_err(e("检查已有表"))?;
            if has_users {
                return Err("库里已有表但没有迁移记录，不像 pulse 的库，拒绝改动".into());
            }
            tracing::info!("空库，建基础表");
            let mut tx = pool.begin().await.map_err(e("开事务"))?;
            sqlx::raw_sql(include_str!("../migrations/base.sql")).execute(&mut *tx).await.map_err(e("建基础表"))?;
            sqlx::query("INSERT INTO schema_migrations(version) SELECT generate_series(1, $1)")
                .bind(GO_VERSION)
                .execute(&mut *tx)
                .await
                .map_err(e("记迁移版本"))?;
            tx.commit().await.map_err(e("提交"))?;
        }
        Some(v) if v < GO_VERSION => {
            return Err(format!("库的迁移版本是 {v}，早于 Pulse 支持的最低版本 {GO_VERSION}，无法升级"));
        }
        Some(_) => {}
    }
    for &(version, label, sql) in MIGRATIONS {
        let done: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = $1)")
            .bind(version)
            .fetch_one(pool)
            .await
            .map_err(e("读迁移版本"))?;
        if done {
            continue;
        }
        tracing::info!(version, "迁移: {label}");
        let mut tx = pool.begin().await.map_err(e("开事务"))?;
        sqlx::raw_sql(sql).execute(&mut *tx).await.map_err(|err| format!("迁移 {version}（{label}）: {err}"))?;
        sqlx::query("INSERT INTO schema_migrations(version) VALUES ($1)").bind(version).execute(&mut *tx).await.map_err(e("记迁移版本"))?;
        tx.commit().await.map_err(e("提交"))?;
    }
    Ok(())
}
