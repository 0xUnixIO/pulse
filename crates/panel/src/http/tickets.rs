//! 工单：管理员处理、用户在自助页提交（见 portal.rs），两边共用这里的读写和图片上传。
//!
//! 图片存在 `<data_dir>/uploads/tickets/`，与 Go 面板同一目录，切换后旧图照常可看。

use std::path::PathBuf;

use axum::extract::multipart::MultipartRejection;
use axum::extract::{DefaultBodyLimit, Multipart, Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get, post};
use axum::{Json, Router};
use chrono::{DateTime, SubsecRound, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgExecutor;

use crate::error::{ApiError, ApiResult};
use crate::model::User;
use crate::state::AppState;

pub const STATUS_OPEN: &str = "open";
pub const STATUS_REPLIED: &str = "replied";
pub const STATUS_CLOSED: &str = "closed";

/// 单张图片上限，与 Go 的提示一致。
const MAX_IMAGE_BYTES: usize = 5 << 20;
/// 请求体上限：图片再加 multipart 的头和分隔符。
const MAX_UPLOAD_BODY: usize = MAX_IMAGE_BYTES + (64 << 10);
/// 每个工单最多几张图。Go 没有限制，公开接口任何持有订阅令牌的人都能传，不设上限会被灌满磁盘。
pub const MAX_IMAGES_PER_TICKET: i64 = 20;

/// 管理后台接口（要管理员登录）。
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/tickets", get(list))
        .route("/v1/tickets/{id}", get(detail))
        .route("/v1/tickets/{id}/reply", post(reply))
        .route("/v1/tickets/{id}/close", post(close))
        .route("/v1/tickets/{id}/reopen", post(reopen))
        .route("/v1/tickets/{id}/images", upload_route(post(upload)))
}

/// 公开接口（不要管理员登录）。图片链接嵌在工单的 Markdown 里，浏览器加载时带不了登录令牌，
/// 靠文件名不可猜保护。
pub fn public_routes() -> Router<AppState> {
    Router::new().route("/v1/uploads/tickets/{name}", get(serve_image))
}

/// 上传图片的路由放宽请求体上限（axum 默认 2MB）。
pub(crate) fn upload_route(r: MethodRouter<AppState>) -> MethodRouter<AppState> {
    r.layer(DefaultBodyLimit::max(MAX_UPLOAD_BODY))
}

#[derive(Clone, Debug, PartialEq, Serialize, sqlx::FromRow)]
pub struct Ticket {
    pub id: String,
    pub user_id: String,
    pub username: String,
    pub title: String,
    pub status: String,
    #[serde(with = "crate::time::go")]
    pub created_at: DateTime<Utc>,
    #[serde(with = "crate::time::go")]
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Serialize, sqlx::FromRow)]
pub struct Message {
    pub id: String,
    pub ticket_id: String,
    /// Markdown。
    pub content: String,
    pub is_admin: bool,
    #[serde(with = "crate::time::go")]
    pub created_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Serialize, sqlx::FromRow)]
pub struct Image {
    pub id: String,
    pub ticket_id: String,
    /// 用户上传时的文件名。
    pub filename: String,
    /// 磁盘上的文件名，也是访问地址的最后一段。
    pub stored_name: String,
    pub size: i64,
    #[serde(with = "crate::time::go")]
    pub created_at: DateTime<Utc>,
}

// 时间列可为空（从 SQLite 迁来），空时按 Go 的零值时间输出。
const ZERO: &str = "'0001-01-01T00:00:00Z'";

fn ticket_columns() -> String {
    format!(
        "id, COALESCE(user_id, '') AS user_id, COALESCE(username, '') AS username, COALESCE(title, '') AS title, \
         COALESCE(status, 'open') AS status, COALESCE(created_at, {ZERO}) AS created_at, COALESCE(updated_at, {ZERO}) AS updated_at"
    )
}

/// 库里存到微秒，返回给前端的时间与之后读出的一致。
fn now() -> DateTime<Utc> {
    Utc::now().trunc_subsecs(6)
}

pub async fn get_ticket(db: impl PgExecutor<'_>, id: &str) -> sqlx::Result<Option<Ticket>> {
    let sql = format!("SELECT {} FROM tickets WHERE id = $1", ticket_columns());
    sqlx::query_as::<_, Ticket>(sqlx::AssertSqlSafe(sql)).bind(id).fetch_optional(db).await
}

/// 按最近更新倒序；给了用户 id 时只列该用户的。
pub async fn list_tickets(db: impl PgExecutor<'_>, user_id: Option<&str>) -> sqlx::Result<Vec<Ticket>> {
    let cols = ticket_columns();
    match user_id {
        Some(uid) => {
            let sql = format!("SELECT {cols} FROM tickets WHERE user_id = $1 ORDER BY updated_at DESC");
            sqlx::query_as::<_, Ticket>(sqlx::AssertSqlSafe(sql)).bind(uid).fetch_all(db).await
        }
        None => sqlx::query_as::<_, Ticket>(sqlx::AssertSqlSafe(format!("SELECT {cols} FROM tickets ORDER BY updated_at DESC"))).fetch_all(db).await,
    }
}

/// 工单详情：`{ticket, messages, images}`。
pub async fn detail_json(db: &sqlx::PgPool, t: Ticket) -> sqlx::Result<Value> {
    let sql = format!(
        "SELECT id, COALESCE(ticket_id, '') AS ticket_id, COALESCE(content, '') AS content, COALESCE(is_admin, FALSE) AS is_admin, \
         COALESCE(created_at, {ZERO}) AS created_at FROM ticket_messages WHERE ticket_id = $1 ORDER BY created_at, id"
    );
    let messages = sqlx::query_as::<_, Message>(sqlx::AssertSqlSafe(sql)).bind(&t.id).fetch_all(db).await?;
    let sql = format!(
        "SELECT id, COALESCE(ticket_id, '') AS ticket_id, COALESCE(filename, '') AS filename, COALESCE(stored_name, '') AS stored_name, \
         COALESCE(size, 0) AS size, COALESCE(created_at, {ZERO}) AS created_at FROM ticket_images WHERE ticket_id = $1 ORDER BY created_at, id"
    );
    let images = sqlx::query_as::<_, Image>(sqlx::AssertSqlSafe(sql)).bind(&t.id).fetch_all(db).await?;
    Ok(json!({ "ticket": t, "messages": messages, "images": images }))
}

/// 用户新建工单，内容作为第一条消息。
pub async fn create_ticket(db: &sqlx::PgPool, user: &User, title: &str, content: &str) -> sqlx::Result<Ticket> {
    let now = now();
    let t = Ticket {
        id: crate::ids::next_string(),
        user_id: user.id.clone(),
        username: user.username.clone(),
        title: title.to_string(),
        status: STATUS_OPEN.to_string(),
        created_at: now,
        updated_at: now,
    };
    let mut tx = db.begin().await?;
    sqlx::query("INSERT INTO tickets (id, user_id, username, title, status, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7)")
        .bind(&t.id)
        .bind(&t.user_id)
        .bind(&t.username)
        .bind(&t.title)
        .bind(&t.status)
        .bind(t.created_at)
        .bind(t.updated_at)
        .execute(&mut *tx)
        .await?;
    insert_message(&mut tx, &t.id, content, false, now).await?;
    tx.commit().await?;
    Ok(t)
}

async fn insert_message(tx: &mut sqlx::PgConnection, ticket_id: &str, content: &str, is_admin: bool, now: DateTime<Utc>) -> sqlx::Result<Message> {
    let m = Message { id: crate::ids::next_string(), ticket_id: ticket_id.to_string(), content: content.to_string(), is_admin, created_at: now };
    sqlx::query("INSERT INTO ticket_messages (id, ticket_id, content, is_admin, created_at) VALUES ($1, $2, $3, $4, $5)")
        .bind(&m.id)
        .bind(&m.ticket_id)
        .bind(&m.content)
        .bind(m.is_admin)
        .bind(m.created_at)
        .execute(&mut *tx)
        .await?;
    Ok(m)
}

/// 追加一条回复，并把工单改成对应状态（管理员回复 → replied，用户回复 → open）。
pub async fn add_reply(db: &sqlx::PgPool, ticket_id: &str, content: &str, is_admin: bool) -> sqlx::Result<Message> {
    let now = now();
    let status = if is_admin { STATUS_REPLIED } else { STATUS_OPEN };
    let mut tx = db.begin().await?;
    let m = insert_message(&mut tx, ticket_id, content, is_admin, now).await?;
    sqlx::query("UPDATE tickets SET status = $2, updated_at = $3 WHERE id = $1").bind(ticket_id).bind(status).bind(now).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(m)
}

#[derive(Deserialize)]
pub struct ReplyBody {
    #[serde(default)]
    pub content: String,
}

/// 回复内容不能为空（Go 不检查，会留下空消息）。
pub fn check_reply(b: &ReplyBody) -> ApiResult<()> {
    if b.content.trim().is_empty() {
        return Err(ApiError::bad("content is required"));
    }
    Ok(())
}

fn uploads_dir(state: &AppState) -> PathBuf {
    state.config.data_dir.join("uploads").join("tickets")
}

/// 允许的扩展名（小写）和对应的 Content-Type。
fn image_type(ext: &str) -> Option<&'static str> {
    match ext {
        "jpg" | "jpeg" => Some("image/jpeg"),
        "png" => Some("image/png"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

/// 按文件头判断真实格式，返回存盘用的扩展名。只看扩展名的话，改个名就能把任意文件传上来。
fn sniff_image(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("gif")
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// 上传时的文件名只留最后一段，去掉控制字符，限制长度。
fn clean_filename(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    base.chars().filter(|c| !c.is_control()).take(200).collect()
}

fn ext_of(name: &str) -> String {
    name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default()
}

/// 磁盘上的文件名只能是「字母数字 + 允许的扩展名」：既挡住路径穿越，也不会读到目录里别的东西。
/// 旧图是 Go 的雪花 id，新图是 32 位十六进制，都符合。合法时返回 Content-Type。
fn stored_type(name: &str) -> Option<&'static str> {
    let (stem, ext) = name.rsplit_once('.')?;
    let ok = !stem.is_empty() && stem.len() <= 64 && stem.bytes().all(|b| b.is_ascii_alphanumeric());
    if ok { image_type(ext) } else { None }
}

const TOO_LARGE: &str = "file too large (max 5MB)";

/// 保存上传的图片（multipart 字段 `file`）并登记到工单下。调用方已确认工单存在且有权访问。
pub async fn save_image(state: &AppState, ticket_id: &str, mp: Result<Multipart, MultipartRejection>) -> ApiResult<Image> {
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ticket_images WHERE ticket_id = $1").bind(ticket_id).fetch_one(&state.db).await?;
    if count >= MAX_IMAGES_PER_TICKET {
        return Err(ApiError::bad(format!("too many images (max {MAX_IMAGES_PER_TICKET})")));
    }
    // 与 Go 相同：请求体解析失败（含超出大小）一律按「文件太大」提示。
    let mut mp = mp.map_err(|_| ApiError::bad(TOO_LARGE))?;
    let mut field = loop {
        match mp.next_field().await.map_err(|_| ApiError::bad(TOO_LARGE))? {
            Some(f) if f.name() == Some("file") => break f,
            Some(_) => continue,
            None => return Err(ApiError::bad("missing file")),
        }
    };
    let filename = clean_filename(field.file_name().unwrap_or(""));
    if image_type(&ext_of(&filename)).is_none() {
        return Err(ApiError::bad("unsupported file type"));
    }
    let mut data = Vec::new();
    while let Some(chunk) = field.chunk().await.map_err(|_| ApiError::bad(TOO_LARGE))? {
        if data.len() + chunk.len() > MAX_IMAGE_BYTES {
            return Err(ApiError::bad(TOO_LARGE));
        }
        data.extend_from_slice(&chunk);
    }
    let ext = sniff_image(&data).ok_or_else(|| ApiError::bad("unsupported file type"))?;

    // 文件名随机（Go 用雪花 id，能按时间猜出别人的图）。
    let stored_name = format!("{}.{ext}", crate::http::auth::random_hex(16));
    let dir = uploads_dir(state);
    let path = dir.join(&stored_name);
    let saved = async {
        tokio::fs::create_dir_all(&dir).await?;
        tokio::fs::write(&path, &data).await
    };
    if let Err(e) = saved.await {
        tracing::error!("保存工单图片失败: {e}");
        return Err(ApiError::Internal("save file failed".into()));
    }
    let img = Image { id: crate::ids::next_string(), ticket_id: ticket_id.to_string(), filename, stored_name, size: data.len() as i64, created_at: now() };
    let r = sqlx::query("INSERT INTO ticket_images (id, ticket_id, filename, stored_name, size, created_at) VALUES ($1, $2, $3, $4, $5, $6)")
        .bind(&img.id)
        .bind(&img.ticket_id)
        .bind(&img.filename)
        .bind(&img.stored_name)
        .bind(img.size)
        .bind(img.created_at)
        .execute(&state.db)
        .await;
    if let Err(e) = r {
        // 没登记上的文件没人引用，删掉。
        let _ = tokio::fs::remove_file(&path).await;
        return Err(e.into());
    }
    Ok(img)
}

async fn serve_image(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    let not_found = || (StatusCode::NOT_FOUND, "404 page not found\n").into_response();
    let Some(ctype) = stored_type(&name) else {
        return not_found();
    };
    match tokio::fs::read(uploads_dir(&state).join(&name)).await {
        Ok(data) => (
            [
                (header::CONTENT_TYPE, ctype),
                // 禁止浏览器按内容猜类型，伪装成图片的 HTML 不会被当作页面执行。
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (header::CACHE_CONTROL, "max-age=86400"),
            ],
            data,
        )
            .into_response(),
        Err(_) => not_found(),
    }
}

async fn list(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    Ok(Json(json!({ "tickets": list_tickets(&state.db, None).await? })))
}

async fn find(state: &AppState, id: &str, msg: &str) -> ApiResult<Ticket> {
    get_ticket(&state.db, id).await?.ok_or_else(|| ApiError::not_found(msg))
}

async fn detail(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let t = find(&state, &id, "not found").await?;
    Ok(Json(detail_json(&state.db, t).await?))
}

async fn reply(State(state): State<AppState>, Path(id): Path<String>, body: axum::body::Bytes) -> ApiResult<Json<Message>> {
    // 已关闭的工单先重新打开再回复，不然回复会把状态悄悄改成"已回复"
    if find(&state, &id, "not found").await?.status == STATUS_CLOSED {
        return Err(ApiError::bad("ticket is closed"));
    }
    let b: ReplyBody = parse(&body)?;
    check_reply(&b)?;
    Ok(Json(add_reply(&state.db, &id, &b.content, true).await?))
}

/// 与 Go 相同：先确认工单存在再解析请求体（不存在时回 404 而不是 400）。
pub fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> ApiResult<T> {
    serde_json::from_slice(body).map_err(|_| ApiError::bad("invalid json"))
}

async fn set_status(state: &AppState, id: &str, status: &str) -> ApiResult<Json<Value>> {
    let n = sqlx::query("UPDATE tickets SET status = $2, updated_at = $3 WHERE id = $1")
        .bind(id)
        .bind(status)
        .bind(now())
        .execute(&state.db)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(ApiError::not_found("not found"));
    }
    Ok(Json(json!({ "ok": true })))
}

async fn close(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    set_status(&state, &id, STATUS_CLOSED).await
}

async fn reopen(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    set_status(&state, &id, STATUS_OPEN).await
}

async fn upload(State(state): State<AppState>, Path(id): Path<String>, mp: Result<Multipart, MultipartRejection>) -> ApiResult<Json<Image>> {
    find(&state, &id, "ticket not found").await?;
    Ok(Json(save_image(&state, &id, mp).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_names() {
        assert_eq!(stored_type("173456789012345678.png"), Some("image/png"));
        assert_eq!(stored_type("0123456789abcdef0123456789abcdef.webp"), Some("image/webp"));
        assert_eq!(stored_type("x.jpeg"), Some("image/jpeg"));
        for bad in ["../etc/passwd", "..png", "a/b.png", "a\\b.png", "abc.svg", "abc.PNG", "abc", ".png", "a.b.png"] {
            assert_eq!(stored_type(bad), None, "{bad}");
        }
    }

    #[test]
    fn sniffing_and_names() {
        assert_eq!(sniff_image(b"\x89PNG\r\n\x1a\nrest"), Some("png"));
        assert_eq!(sniff_image(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("jpg"));
        assert_eq!(sniff_image(b"GIF89a..."), Some("gif"));
        assert_eq!(sniff_image(b"RIFF\0\0\0\0WEBPVP8 "), Some("webp"));
        assert_eq!(sniff_image(b"<html><script>"), None);
        assert_eq!(clean_filename("C:\\Users\\me\\shot.PNG"), "shot.PNG");
        assert_eq!(clean_filename("../../a\nb.png"), "ab.png");
        assert_eq!(ext_of("shot.PNG"), "png");
        assert_eq!(ext_of("noext"), "");
    }
}
