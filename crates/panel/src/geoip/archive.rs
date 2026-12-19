//! 从 MaxMind 的 tar.gz 里取出 .mmdb。
//!
//! 只认文件名恰好是目标名的普通文件，内容写到调用方给的固定路径；包里的路径只用来比对文件名，
//! 从不拿来拼写入路径，所以 `../`、绝对路径、链接都碰不到别的文件。

use std::io::{Read, Write};
use std::path::Path;

use flate2::read::GzDecoder;

/// 单个库文件最大体积（City 库约 60 MB）。
const MAX_FILE: u64 = 512 << 20;

pub fn extract(archive_gz: &[u8], target: &str, dest: &Path) -> Result<(), String> {
    let mut ar = tar::Archive::new(GzDecoder::new(archive_gz));
    for entry in ar.entries().map_err(|e| format!("读取 tar: {e}"))? {
        let mut entry = entry.map_err(|e| format!("读取 tar: {e}"))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path().map_err(|e| format!("读取 tar: {e}"))?;
        if path.file_name().and_then(|n| n.to_str()) != Some(target) {
            continue;
        }
        let mut out = std::fs::File::create(dest).map_err(|e| format!("创建文件: {e}"))?;
        let mut limited = (&mut entry).take(MAX_FILE + 1);
        let n = std::io::copy(&mut limited, &mut out).map_err(|e| format!("写入文件: {e}"))?;
        if n > MAX_FILE {
            return Err("库文件过大".into());
        }
        out.flush().map_err(|e| format!("写入文件: {e}"))?;
        return Ok(());
    }
    Err(format!("tar 中未找到 {target}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;

    /// 造一个 tar.gz；名字直接写进头部，可以造出 `../` 这类 tar 库本身拒绝写的路径。
    fn targz(entries: &[(&str, tar::EntryType, &[u8])]) -> Vec<u8> {
        let mut b = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        for (name, kind, data) in entries {
            let mut h = tar::Header::new_gnu();
            h.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            h.set_entry_type(*kind);
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            if *kind == tar::EntryType::Symlink {
                h.set_link_name("/etc/passwd").unwrap();
            }
            h.set_cksum();
            b.append(&h, *data).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn extracts_only_the_named_regular_file() {
        let dir = std::env::temp_dir().join(format!("pulse-geoip-archive-{}", crate::ids::next()));
        let inner = dir.join("work");
        std::fs::create_dir_all(&inner).unwrap();
        let dest = inner.join("out.mmdb");
        let gz = targz(&[
            ("GeoLite2-City_20261218/", tar::EntryType::Directory, b""),
            ("../GeoLite2-City.mmdb.evil", tar::EntryType::Regular, b"evil"),
            ("GeoLite2-City_20261218/GeoLite2-City.mmdb", tar::EntryType::Symlink, b""),
            ("../../GeoLite2-City.mmdb", tar::EntryType::Regular, b"real"),
            ("GeoLite2-City_20261218/GeoLite2-City.mmdb", tar::EntryType::Regular, b"second"),
        ]);
        extract(&gz, "GeoLite2-City.mmdb", &dest).unwrap();
        // 第一个同名普通文件的内容写到了指定位置，包里的路径没有被用来写文件
        assert_eq!(std::fs::read(&dest).unwrap(), b"real");
        assert!(!dir.join("GeoLite2-City.mmdb").exists());
        assert!(!dir.join("GeoLite2-City.mmdb.evil").exists());
        assert_eq!(std::fs::read_dir(&inner).unwrap().count(), 1);

        let err = extract(&targz(&[("x/GeoLite2-ASN.mmdb", tar::EntryType::Regular, b"a")]), "GeoLite2-City.mmdb", &dest).unwrap_err();
        assert!(err.contains("未找到"), "{err}");
        assert!(extract(b"not gzip", "GeoLite2-City.mmdb", &dest).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
