//! IP 归属地（MaxMind GeoLite2 City + ASN 两个库）：下载、加载、查询，下载完立即换上新库，不用重启。
//! 其他模块只用 [`GeoIp::lookup`] / [`GeoIp::ready`]，签名不要改。

mod archive;

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use maxminddb::{Reader, geoip2};
use parking_lot::RwLock;
use serde::Serialize;

/// 设置项的键。
pub mod keys {
    pub const LICENSE_KEY: &str = "maxmind_license_key";
    /// 上次下载成功的时间（RFC3339）。
    pub const LAST_DOWNLOAD: &str = "maxmind_last_download";
}

/// MaxMind 的下载地址。
pub const DOWNLOAD_BASE: &str = "https://download.maxmind.com/app/geoip_download";
const CITY: &str = "GeoLite2-City";
const ASN: &str = "GeoLite2-ASN";
/// 压缩包最大体积（City 库约 35 MB）。
const MAX_ARCHIVE: usize = 256 << 20;

/// 与 Go `geoip.Info` 的 JSON 相同。
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Info {
    pub ip: String,
    pub country_code: String,
    pub country_name: String,
    pub region: String,
    pub city: String,
    pub asn: u32,
    pub asn_org: String,
    pub lat: f64,
    pub lon: f64,
    pub timezone: String,
}

struct Dbs {
    city: Reader<Vec<u8>>,
    asn: Reader<Vec<u8>>,
}

pub struct GeoIp {
    dir: PathBuf,
    dbs: RwLock<Option<Arc<Dbs>>>,
    download_base: RwLock<String>,
    downloading: AtomicBool,
}

impl GeoIp {
    /// 库文件放在 `dir` 下；还没下载时 [`ready`](Self::ready) 为假，查询返回 `None`。
    pub fn new(dir: PathBuf) -> Self {
        let dbs = match open(&dir.join(format!("{CITY}.mmdb")), &dir.join(format!("{ASN}.mmdb"))) {
            Ok(d) => Some(Arc::new(d)),
            Err(e) => {
                tracing::debug!("GeoIP 库未加载: {e}");
                None
            }
        };
        Self { dir, dbs: RwLock::new(dbs), download_base: RwLock::new(DOWNLOAD_BASE.into()), downloading: AtomicBool::new(false) }
    }

    pub fn ready(&self) -> bool {
        self.dbs.read().is_some()
    }

    /// 改下载地址（测试里指向假服务）。
    pub fn set_download_base(&self, base: &str) {
        *self.download_base.write() = base.to_string();
    }

    pub fn downloading(&self) -> bool {
        self.downloading.load(Ordering::Relaxed)
    }

    /// 库已加载时总返回 `Some`（查不到的字段为空），与 Go 一样。
    pub fn lookup(&self, ip: IpAddr) -> Option<Info> {
        let dbs = self.dbs.read().clone()?;
        let ip = match ip {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
            v4 => v4,
        };
        let mut info = Info { ip: ip.to_string(), ..Info::default() };
        if let Some(c) = dbs.city.lookup(ip).ok().and_then(|r| r.decode::<geoip2::City>().ok().flatten()) {
            // 优先中文名
            let name = |n: &geoip2::Names| n.simplified_chinese.or(n.english).unwrap_or_default().to_string();
            info.country_code = c.country.iso_code.unwrap_or_default().to_string();
            info.country_name = name(&c.country.names);
            info.region = c.subdivisions.first().map(|s| name(&s.names)).unwrap_or_default();
            info.city = name(&c.city.names);
            info.lat = c.location.latitude.unwrap_or_default();
            info.lon = c.location.longitude.unwrap_or_default();
            info.timezone = c.location.time_zone.unwrap_or_default().to_string();
        }
        if let Some(a) = dbs.asn.lookup(ip).ok().and_then(|r| r.decode::<geoip2::Asn>().ok().flatten()) {
            info.asn = a.autonomous_system_number.unwrap_or_default();
            info.asn_org = a.autonomous_system_organization.unwrap_or_default().to_string();
        }
        Some(info)
    }

    /// 查主机名或 IP（主机名先解析，取第一个地址）。库未加载时报错。
    pub async fn lookup_host(&self, host: &str) -> Result<Info, String> {
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        let ip = match bare.parse::<IpAddr>() {
            Ok(ip) => ip,
            Err(_) => {
                let resolved = tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host((host, 0))).await;
                match resolved {
                    Ok(Ok(mut addrs)) => addrs.next().map(|a| a.ip()).ok_or_else(|| format!("DNS 解析 {host:?} 失败: 没有地址"))?,
                    Ok(Err(e)) => return Err(format!("DNS 解析 {host:?} 失败: {e}")),
                    Err(_) => return Err(format!("DNS 解析 {host:?} 失败: 超时")),
                }
            }
        };
        self.lookup(ip).ok_or_else(|| "数据库未加载，请先下载".to_string())
    }

    /// 下载并记下下载时间（定时任务据此判断是否满一周）。
    pub async fn update(&self, db: &sqlx::PgPool, license_key: &str) -> Result<(), String> {
        self.download(license_key).await?;
        let now = crate::time::format_secs(chrono::Utc::now());
        crate::model::settings::set(db, keys::LAST_DOWNLOAD, &now).await.map_err(|e| format!("记录下载时间: {e}"))
    }

    /// 下载 City 和 ASN 两个库并换上。两个都下载、校验成功才替换，失败时旧库照常可用。
    /// 同一时间只允许一个下载。错误信息里没有 license key。
    pub async fn download(&self, license_key: &str) -> Result<(), String> {
        if self.downloading.swap(true, Ordering::AcqRel) {
            return Err("已有下载在进行".into());
        }
        struct Done<'a>(&'a AtomicBool);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _done = Done(&self.downloading);

        tokio::fs::create_dir_all(&self.dir).await.map_err(|e| format!("创建目录: {e}"))?;
        let base = self.download_base.read().clone();
        let mut fetched = Vec::new();
        for edition in [CITY, ASN] {
            let tmp = self.dir.join(format!(".{edition}.mmdb.tmp"));
            let res = fetch_edition(&base, edition, license_key, tmp.clone()).await.map_err(|e| format!("下载 {edition}: {e}"));
            match res {
                Ok(reader) => fetched.push((tmp, self.dir.join(format!("{edition}.mmdb")), reader)),
                Err(e) => {
                    let _ = tokio::fs::remove_file(&tmp).await;
                    for (t, _, _) in &fetched {
                        let _ = tokio::fs::remove_file(t).await;
                    }
                    return Err(e);
                }
            }
        }
        for (tmp, dest, _) in &fetched {
            tokio::fs::rename(tmp, dest).await.map_err(|e| format!("保存库文件: {e}"))?;
        }
        let mut readers = fetched.into_iter().map(|(_, _, r)| r);
        if let (Some(city), Some(asn)) = (readers.next(), readers.next()) {
            *self.dbs.write() = Some(Arc::new(Dbs { city, asn }));
        }
        tracing::info!("GeoIP 库已更新");
        Ok(())
    }
}

fn open(city: &std::path::Path, asn: &std::path::Path) -> Result<Dbs, String> {
    let city = Reader::open_readfile(city).map_err(|e| format!("打开 City 库: {e}"))?;
    let asn = Reader::open_readfile(asn).map_err(|e| format!("打开 ASN 库: {e}"))?;
    Ok(Dbs { city, asn })
}

static CLIENT: std::sync::LazyLock<reqwest::Client> =
    std::sync::LazyLock::new(|| reqwest::Client::builder().timeout(Duration::from_secs(120)).build().unwrap_or_default());

/// 下载一个库的 tar.gz，取出 .mmdb 写到 `tmp`，打开校验后返回。
async fn fetch_edition(base: &str, edition: &str, key: &str, tmp: PathBuf) -> Result<Reader<Vec<u8>>, String> {
    let req = CLIENT.get(base).query(&[("edition_id", edition), ("license_key", key), ("suffix", "tar.gz")]);
    // 地址里有 license key，错误信息去掉地址
    let mut resp = req.send().await.map_err(|e| format!("请求失败: {}", e.without_url()))?;
    if resp.status() != reqwest::StatusCode::OK {
        return Err(format!("HTTP {}", resp.status().as_u16()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("读取失败: {}", e.without_url()))? {
        if body.len() + chunk.len() > MAX_ARCHIVE {
            return Err("压缩包过大".into());
        }
        body.extend_from_slice(&chunk);
    }
    let target = format!("{edition}.mmdb");
    let kind = if edition == CITY { "City" } else { "ASN" };
    tokio::task::spawn_blocking(move || {
        archive::extract(&body, &target, &tmp)?;
        let reader = Reader::open_readfile(&tmp).map_err(|e| format!("库文件无效: {e}"))?;
        if !reader.metadata().database_type.contains(kind) {
            return Err(format!("库类型不对: {}", reader.metadata().database_type));
        }
        Ok(reader)
    })
    .await
    .map_err(|e| e.to_string())?
}
