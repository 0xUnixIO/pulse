//! 自升级：下载新版本，校验 SHA-256 并试运行，保留旧版本后替换程序文件。
//! 之后由调用方退出进程，systemd 拉起新版本。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use pulse_api::wire::UpdateRequest;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

/// 程序文件大小上限。
const MAX_SIZE: u64 = 256 << 20;

static RUNNING: AtomicBool = AtomicBool::new(false);

pub async fn install(req: &UpdateRequest) -> Result<(), String> {
    if RUNNING.swap(true, Ordering::AcqRel) {
        return Err("已有一次升级在进行".into());
    }
    let r = install_inner(req).await;
    RUNNING.store(false, Ordering::Release);
    r
}

async fn install_inner(req: &UpdateRequest) -> Result<(), String> {
    let exe = std::env::current_exe().and_then(std::fs::canonicalize).map_err(|e| format!("找不到程序文件: {e}"))?;
    let new = sibling(&exe, "new");
    tracing::info!(version = %req.version, url = %req.url, "开始升级");
    download(&req.url, &new, &req.sha256).await.inspect_err(|_| {
        let _ = std::fs::remove_file(&new);
    })?;
    let ran = tokio::time::timeout(Duration::from_secs(10), tokio::process::Command::new(&new).arg("version").output())
        .await
        .map_err(|_| "新版本试运行超时".to_string())?
        .map_err(|e| format!("新版本无法运行: {e}"))?;
    let reported = String::from_utf8_lossy(&ran.stdout).trim().to_string();
    if !ran.status.success() || reported != req.version {
        let _ = std::fs::remove_file(&new);
        return Err(format!("新版本自报版本 {reported:?}，期望 {:?}", req.version));
    }
    let backup = sibling(&exe, "bak");
    std::fs::copy(&exe, &backup).map_err(|e| format!("备份旧版本失败: {e}"))?;
    std::fs::rename(&new, &exe).map_err(|e| format!("替换程序文件失败: {e}"))?;
    tracing::info!(version = %req.version, backup = %backup.display(), "新版本已就位，即将重启");
    Ok(())
}

fn sibling(exe: &Path, ext: &str) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(".");
    name.push(ext);
    exe.with_file_name(name)
}

async fn download(url: &str, to: &Path, sha256: &str) -> Result<(), String> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(600)).build().map_err(|e| e.to_string())?;
    let mut resp = client.get(url).send().await.and_then(|r| r.error_for_status()).map_err(|e| format!("下载失败: {e}"))?;
    if resp.content_length().is_some_and(|n| n > MAX_SIZE) {
        return Err("文件过大".into());
    }
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        let f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o755).open(to).map_err(|e| format!("{}: {e}", to.display()))?;
        tokio::fs::File::from_std(f)
    };
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("下载中断: {e}"))? {
        size += chunk.len() as u64;
        if size > MAX_SIZE {
            return Err("文件过大".into());
        }
        hasher.update(&chunk);
        file.write_all(&chunk).await.map_err(|e| e.to_string())?;
    }
    file.sync_all().await.map_err(|e| e.to_string())?;
    let got: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if !got.eq_ignore_ascii_case(sha256.trim()) {
        return Err(format!("SHA-256 不符：下载到 {got}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sibling_names() {
        let p = Path::new("/usr/local/bin/pulse-node");
        assert_eq!(sibling(p, "new"), PathBuf::from("/usr/local/bin/pulse-node.new"));
        assert_eq!(sibling(p, "bak"), PathBuf::from("/usr/local/bin/pulse-node.bak"));
    }
}
