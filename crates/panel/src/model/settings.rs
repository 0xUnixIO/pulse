//! `settings` 键值表。

use sqlx::PgExecutor;

pub async fn get(db: impl PgExecutor<'_>, key: &str) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT value FROM settings WHERE key = $1").bind(key).fetch_optional(db).await
}

/// 没有时返回空串。
pub async fn get_or_empty(db: impl PgExecutor<'_>, key: &str) -> sqlx::Result<String> {
    Ok(get(db, key).await?.unwrap_or_default())
}

pub async fn set(db: impl PgExecutor<'_>, key: &str, value: &str) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO settings (key, value) VALUES ($1, $2) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(key)
        .bind(value)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn delete(db: impl PgExecutor<'_>, key: &str) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM settings WHERE key = $1").bind(key).execute(db).await?;
    Ok(())
}
