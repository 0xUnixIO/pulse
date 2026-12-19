//! 数据库备份到 Cloudflare R2，以及从备份还原。
//!
//! 与 Go 面板相同：用 `COPY ... TO STDOUT` 把每张表导成 CSV，打成一个 zip（每表一个文件）上传，
//! 不依赖 pg_dump。全程在内存里，不落临时文件；R2 凭据与库地址不进日志和错误信息。

pub mod s3;
pub mod zip;

use std::collections::HashSet;
use std::io::Read;

use chrono::Utc;
use reqwest::Url;
use serde::Serialize;
use sqlx::PgPool;
use sqlx::postgres::PgPoolCopyExt;

use crate::model::settings;

/// 备份对象名的前缀，列表和还原只认它。
pub const PREFIX: &str = "pulse_backup_";
/// 还原时下载的备份最大体积。
const MAX_BACKUP: usize = 1 << 30;

/// 不备份、也不还原的表：会话类令牌泄露了能直接登录，还原旧令牌会让已退出的会话复活；
/// 访问审计日志只留一天、体量最大；迁移记录跟随程序版本，不能被旧备份覆盖。
const SKIP_TABLES: &[&str] = &[
    "schema_migrations",
    "sessions",
    "portal_sessions",
    "enroll_tokens",
    "access_logs",
    // 节点 TLS 证书的私钥：丢了重新申请即可，不该随备份流出
    "tls_certificates",
    // 节点长连接的运行状态，节点连上时重建。用量游标（node_usage_cursor）要留着：
    // 还原后用户流量回到备份时刻，游标也回到那一刻，之后的报告正好补记这段用量，不会重复计费。
    "node_config_state",
    "node_link_peers",
    // 只留半小时的中转分摊权重
    "nic_recent",
];

/// 设置项的键。
pub mod keys {
    pub const ACCOUNT_ID: &str = "backup_cf_account_id";
    pub const ACCESS_KEY_ID: &str = "backup_cf_access_key_id";
    pub const SECRET_KEY: &str = "backup_cf_secret_key";
    pub const BUCKET: &str = "backup_cf_bucket_name";
    pub const INTERVAL_HOURS: &str = "backup_interval_hours";
    pub const KEEP_COUNT: &str = "backup_keep_count";
    pub const LAST_AT: &str = "backup_last_at";
    /// 自定义 S3 地址（如 R2 欧盟区 `https://<账号>.eu.r2.cloudflarestorage.com`），界面上没有，缺省按账号拼。
    pub const ENDPOINT: &str = "backup_r2_endpoint";
}

/// 同一时间只做一件事：定时备份、手动备份、还原互斥。
static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// R2 配置。
pub struct Config {
    pub account_id: String,
    pub access_key_id: String,
    pub secret_key: String,
    pub bucket: String,
    pub endpoint: String,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config").field("account_id", &self.account_id).field("bucket", &self.bucket).finish_non_exhaustive()
    }
}

impl Config {
    pub async fn load(db: &PgPool) -> sqlx::Result<Self> {
        Ok(Self {
            account_id: settings::get_or_empty(db, keys::ACCOUNT_ID).await?,
            access_key_id: settings::get_or_empty(db, keys::ACCESS_KEY_ID).await?,
            secret_key: settings::get_or_empty(db, keys::SECRET_KEY).await?,
            bucket: settings::get_or_empty(db, keys::BUCKET).await?,
            endpoint: settings::get_or_empty(db, keys::ENDPOINT).await?,
        })
    }

    /// 四项都填了才算配置好。
    pub fn valid(&self) -> bool {
        !self.account_id.is_empty() && !self.access_key_id.is_empty() && !self.secret_key.is_empty() && !self.bucket.is_empty()
    }

    fn bucket(&self) -> Result<s3::Bucket, String> {
        check_account_id(&self.account_id)?;
        check_bucket_name(&self.bucket)?;
        let endpoint = if self.endpoint.is_empty() { format!("https://{}.r2.cloudflarestorage.com", self.account_id) } else { self.endpoint.clone() };
        let url = Url::parse(&endpoint).map_err(|_| "R2 地址无效".to_string())?;
        // 备份里是全部用户数据，只走 HTTPS（本机地址除外，测试用）。
        let loopback = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
        if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
            return Err("R2 地址必须是 https".into());
        }
        Ok(s3::Bucket { endpoint: url, name: self.bucket.clone(), access_key_id: self.access_key_id.clone(), secret_key: self.secret_key.clone() })
    }
}

/// 账号 ID 拼进主机名，只允许字母数字，防止拼出别的地址。
pub fn check_account_id(s: &str) -> Result<(), String> {
    if s.is_empty() || s.bytes().all(|b| b.is_ascii_alphanumeric()) { Ok(()) } else { Err("Account ID 只能包含字母和数字".into()) }
}

pub fn check_bucket_name(s: &str) -> Result<(), String> {
    if s.is_empty() || s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_') {
        Ok(())
    } else {
        Err("Bucket 名称只能包含字母、数字、-、_、.".into())
    }
}

/// 备份对象名只接受本面板生成的格式。
pub fn check_key(key: &str) -> Result<(), String> {
    let ok = key.starts_with(PREFIX) && key.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) && !key.contains("..");
    if ok { Ok(()) } else { Err("无效的备份文件名".into()) }
}

/// 列表里的一项，JSON 与 Go 相同。
#[derive(Serialize)]
pub struct BackupObject {
    pub key: String,
    #[serde(with = "crate::time::go")]
    pub last_modified: chrono::DateTime<Utc>,
    pub size: i64,
}

/// 备份一次。没配置 R2 时返回 `Ok(None)`，成功返回对象名。
pub async fn run(db: &PgPool) -> Result<Option<String>, String> {
    let cfg = Config::load(db).await.map_err(|e| format!("读取备份配置: {e}"))?;
    if !cfg.valid() {
        return Ok(None);
    }
    let bucket = cfg.bucket()?;
    let _guard = LOCK.lock().await;
    let now = Utc::now();
    let data = dump(db).await.map_err(|e| format!("创建备份: {e}"))?;
    let key = format!("{PREFIX}{}.zip", now.format("%Y%m%d_%H%M%S"));
    bucket.put(&key, data).await.map_err(|e| format!("上传到 R2: {e}"))?;
    tracing::info!(key, "数据库已备份到 R2");
    settings::set(db, keys::LAST_AT, &crate::time::format_secs(Utc::now())).await.map_err(|e| format!("记录备份时间: {e}"))?;

    let keep: usize = settings::get_or_empty(db, keys::KEEP_COUNT).await.ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0);
    if let Err(e) = prune(&bucket, keep).await {
        tracing::warn!("清理旧备份失败: {e}");
    }
    Ok(Some(key))
}

/// 只留最新的 `keep` 份，0 表示不限。
async fn prune(bucket: &s3::Bucket, keep: usize) -> Result<(), String> {
    if keep == 0 {
        return Ok(());
    }
    let mut objects = bucket.list(PREFIX).await?;
    if objects.len() <= keep {
        return Ok(());
    }
    // 按修改时间从旧到新，不依赖返回顺序和文件名格式
    objects.sort_by_key(|o| o.last_modified);
    let n = objects.len() - keep;
    for o in &objects[..n] {
        match bucket.delete(&o.key).await {
            Ok(()) => tracing::info!(key = o.key, "已删除旧备份"),
            Err(e) => tracing::warn!(key = o.key, "删除旧备份失败: {e}"),
        }
    }
    Ok(())
}

/// R2 里的全部备份，新的在前。
pub async fn list(cfg: &Config) -> Result<Vec<BackupObject>, String> {
    let mut objects: Vec<BackupObject> = cfg
        .bucket()?
        .list(PREFIX)
        .await?
        .into_iter()
        .map(|o| BackupObject { key: o.key, last_modified: o.last_modified.unwrap_or_else(crate::time::zero), size: o.size })
        .collect();
    objects.sort_by(|a, b| b.last_modified.cmp(&a.last_modified).then_with(|| b.key.cmp(&a.key)));
    Ok(objects)
}

/// 下载并还原一份备份，返回还原了几张表。
pub async fn restore_from_r2(db: &PgPool, cfg: &Config, key: &str) -> Result<usize, String> {
    check_key(key)?;
    let bucket = cfg.bucket()?;
    let _guard = LOCK.lock().await;
    let data = bucket.get(key, MAX_BACKUP).await.map_err(|e| format!("下载备份: {e}"))?;
    restore(db, &data).await
}

fn quote_ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

async fn public_tables(db: &PgPool) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("SELECT tablename::text FROM pg_tables WHERE schemaname = 'public' ORDER BY tablename").fetch_all(db).await
}

/// 把要备份的表导成 zip。表名取自系统表并加引号，不来自外部输入。
pub async fn dump(db: &PgPool) -> Result<Vec<u8>, String> {
    let tables = public_tables(db).await.map_err(|e| format!("枚举表: {e}"))?;
    let mut w = zip::Writer::new(Utc::now());
    for table in tables.iter().filter(|t| !SKIP_TABLES.contains(&t.as_str())) {
        let sql = format!("COPY public.{} TO STDOUT (FORMAT csv, HEADER)", quote_ident(table));
        let stream = db.copy_out_raw(&sql).await.map_err(|e| format!("导出表 {table}: {e}"))?;
        // 面板没有直接依赖 futures，借 axum 的 Body 逐块读这个流。
        let mut body = axum::body::Body::from_stream(stream);
        let mut entry = zip::Writer::entry(&format!("{table}.csv"));
        while let Some(chunk) = next_chunk(&mut body).await.map_err(|e| format!("导出表 {table}: {e}"))? {
            entry.write(&chunk).map_err(|e| format!("压缩表 {table}: {e}"))?;
        }
        w.add(entry).map_err(|e| format!("压缩表 {table}: {e}"))?;
    }
    w.finish().map_err(|e| e.to_string())
}

async fn next_chunk(body: &mut axum::body::Body) -> Result<Option<bytes::Bytes>, axum::Error> {
    use axum::body::HttpBody;
    loop {
        match std::future::poll_fn(|cx| std::pin::Pin::new(&mut *body).poll_frame(cx)).await {
            None => return Ok(None),
            Some(Err(e)) => return Err(e),
            Some(Ok(frame)) => {
                if let Ok(data) = frame.into_data() {
                    return Ok(Some(data));
                }
            }
        }
    }
}

/// 还原 zip 备份，整个过程在一个事务里，任何一步失败整体回滚：
/// 先一次清空包里的所有表，再逐表导入，外键在提交时统一检查（外键都是可延迟的）。
/// 引用这些表、但不随备份还原的运行状态（门户会话、注册令牌、节点连接状态）跟着清空，用户重新登录、节点重连后重建。
/// 不在当前库里的表、[`SKIP_TABLES`] 里的表跳过。导入后把自增序列调到最大 id 之后。
pub async fn restore(db: &PgPool, data: &[u8]) -> Result<usize, String> {
    let archive = zip::Archive::parse(data)?;
    let existing: HashSet<String> = public_tables(db).await.map_err(|e| format!("枚举表: {e}"))?.into_iter().collect();
    let mut tables = Vec::new();
    for entry in archive.entries() {
        let Some(table) = entry.name.strip_suffix(".csv").filter(|t| existing.contains(*t) && !SKIP_TABLES.contains(t)) else {
            tracing::warn!(entry = entry.name, "还原时跳过备份里的条目");
            continue;
        };
        if tables.iter().any(|(t, _)| *t == table) {
            return Err(format!("备份里表 {table} 重复"));
        }
        tables.push((table, entry));
    }
    let mut tx = db.begin().await.map_err(|e| format!("开启还原事务: {e}"))?;
    sqlx::query("SET CONSTRAINTS ALL DEFERRED").execute(&mut *tx).await.map_err(|e| e.to_string())?;
    if !tables.is_empty() {
        let list = tables.iter().map(|(t, _)| format!("public.{}", quote_ident(t))).collect::<Vec<_>>().join(", ");
        sqlx::query(sqlx::AssertSqlSafe(format!("TRUNCATE TABLE {list} CASCADE"))).execute(&mut *tx).await.map_err(|e| format!("清空表: {e}"))?;
    }
    for (table, entry) in &tables {
        restore_table(&mut tx, table, archive.open(entry)?).await.map_err(|e| format!("还原表 {table}: {e}"))?;
    }
    tx.commit().await.map_err(|e| format!("提交还原（数据之间的引用对不上）: {e}"))?;
    Ok(tables.len())
}

async fn restore_table(tx: &mut sqlx::PgTransaction<'_>, table: &str, mut reader: zip::EntryReader<'_>) -> Result<(), String> {
    let qualified = format!("public.{}", quote_ident(table));
    // 列名及其自增序列（pg_get_serial_sequence 返回已加引号的名字）
    let columns: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT a.attname::text, pg_get_serial_sequence($1, a.attname::text)
         FROM pg_attribute a WHERE a.attrelid = $1::regclass AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum",
    )
    .bind(&qualified)
    .fetch_all(&mut **tx)
    .await
    .map_err(|e| e.to_string())?;

    // 按 CSV 表头里的列名导入，表结构的列顺序变了也能还原；表头里的列必须都存在。
    let mut buf = vec![0u8; 256 * 1024];
    let mut head = Vec::new();
    let line_end = loop {
        if let Some(i) = head.iter().position(|&b| b == b'\n') {
            break i;
        }
        let n = reader.read(&mut buf).map_err(|e| format!("解压: {e}"))?;
        if n == 0 || head.len() > 1 << 20 {
            break head.len();
        }
        head.extend_from_slice(&buf[..n]);
    };
    let names = parse_csv_header(&head[..line_end])?;
    for n in &names {
        if !columns.iter().any(|(c, _)| c == n) {
            return Err(format!("当前表里没有列 {n}"));
        }
    }

    if !names.is_empty() {
        let cols = names.iter().map(|n| quote_ident(n)).collect::<Vec<_>>().join(", ");
        let sql = format!("COPY {qualified} ({cols}) FROM STDIN (FORMAT csv, HEADER)");
        let mut copy = tx.copy_in_raw(&sql).await.map_err(|e| e.to_string())?;
        let fed = async {
            copy.send(head.as_slice()).await.map_err(|e| e.to_string())?;
            loop {
                let n = reader.read(&mut buf).map_err(|e| format!("解压: {e}"))?;
                if n == 0 {
                    break;
                }
                copy.send(&buf[..n]).await.map_err(|e| e.to_string())?;
            }
            reader.verify()
        }
        .await;
        match fed {
            Ok(()) => copy.finish().await.map_err(|e| e.to_string()).map(drop)?,
            Err(e) => {
                let _ = copy.abort(e.clone()).await;
                return Err(e);
            }
        }
    }

    for (col, seq) in &columns {
        let Some(seq) = seq else { continue };
        let sql = format!("SELECT setval($1::regclass, COALESCE((SELECT MAX({}) FROM {qualified}), 0) + 1, false)", quote_ident(col));
        sqlx::query(sqlx::AssertSqlSafe(sql)).bind(seq).execute(&mut **tx).await.map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// 解析 CSV 表头（Postgres 只在列名含特殊字符时加引号）。
fn parse_csv_header(line: &[u8]) -> Result<Vec<String>, String> {
    let line = std::str::from_utf8(line).map_err(|_| "表头不是 UTF-8".to_string())?.trim_end_matches('\r');
    if line.is_empty() {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars().peekable();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                chars.next();
                cur.push('"');
            }
            ('"', _) => quoted = !quoted,
            (',', false) => names.push(std::mem::take(&mut cur)),
            (c, _) => cur.push(c),
        }
    }
    if quoted {
        return Err("表头格式错误".into());
    }
    names.push(cur);
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header() {
        assert_eq!(parse_csv_header(b"id,username,\"we\"\"ird,col\"\r").unwrap(), ["id", "username", "we\"ird,col"]);
        assert!(parse_csv_header(b"").unwrap().is_empty());
        assert!(parse_csv_header(b"\"open").is_err());
    }

    #[test]
    fn validation() {
        assert!(check_key("pulse_backup_20261218_010203.zip").is_ok());
        for bad in ["", "other.zip", "pulse_backup_../x", "pulse_backup_a/b.zip", "pulse_backup_a?b"] {
            assert!(check_key(bad).is_err(), "{bad}");
        }
        assert!(check_account_id("0123abcdef").is_ok());
        assert!(check_account_id("evil.com/x?").is_err());
        assert!(check_bucket_name("my-bucket").is_ok());
        assert!(check_bucket_name("a/b").is_err());
        let cfg = Config { account_id: "acc".into(), access_key_id: "k".into(), secret_key: "s".into(), bucket: "b".into(), endpoint: String::new() };
        assert_eq!(cfg.bucket().unwrap().endpoint.as_str(), "https://acc.r2.cloudflarestorage.com/");
        let plain = Config { endpoint: "http://example.com".into(), ..cfg };
        assert!(plain.bucket().is_err());
        assert!(!format!("{plain:?}").contains("\"s\""));
    }
}
