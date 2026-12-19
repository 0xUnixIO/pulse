//! 本地保存最近一次生效的配置，重启后先按它服务，不必等面板。

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use pulse_api::config::NodeConfig;

pub struct ConfigStore {
    path: PathBuf,
}

impl ConfigStore {
    pub fn new(dir: &Path) -> Self {
        Self { path: dir.join("node-config.json") }
    }

    pub fn load(&self) -> io::Result<Option<NodeConfig>> {
        match std::fs::read(&self.path) {
            Ok(b) => Ok(Some(serde_json::from_slice(&b).map_err(io::Error::other)?)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// 写临时文件再改名，断电也不会留下半份配置。含私钥和用户凭据，只有本用户可读。
    pub fn save(&self, cfg: &NodeConfig) -> io::Result<()> {
        write_private(&self.path, &serde_json::to_vec(cfg).map_err(io::Error::other)?)
    }
}

/// 原子地写一个只有本用户可读的文件。
pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)?;
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn save_and_load() {
        let dir = std::env::temp_dir().join(format!("pulse-node-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = ConfigStore::new(&dir);
        assert!(store.load().unwrap().is_none());
        let cfg = NodeConfig { revision: 42, ..Default::default() };
        store.save(&cfg).unwrap();
        assert_eq!(store.load().unwrap(), Some(cfg));
        let mode = std::fs::metadata(dir.join("node-config.json")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
