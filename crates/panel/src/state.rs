//! 各处共用的状态。

use std::ops::Deref;
use std::sync::Arc;

use sqlx::PgPool;

use crate::config::Config;
use crate::http::auth::LoginLimiter;

#[derive(Clone)]
pub struct AppState(Arc<Inner>);

pub struct Inner {
    pub db: PgPool,
    pub config: Config,
    /// 管理员登录，按来源 IP 计失败次数。
    pub login_limiter: LoginLimiter,
    /// 用户自助页密码登录，按账号（小写）计失败次数：来源 IP 可以伪造。
    pub portal_login_limiter: LoginLimiter<String>,
    pub geoip: crate::geoip::GeoIp,
    pub hub: crate::hub::Hub,
    /// 改了会影响节点配置的数据（用户、授权、入站、接入地址、节点）后递增，节点通道据此重新下发。
    changes: tokio::sync::watch::Sender<u64>,
}

impl AppState {
    pub fn new(db: PgPool, config: Config) -> Self {
        let geoip = crate::geoip::GeoIp::new(config.data_dir.join("geoip"));
        Self(Arc::new(Inner {
            db,
            config,
            login_limiter: LoginLimiter::default(),
            portal_login_limiter: LoginLimiter::default(),
            geoip,
            hub: crate::hub::Hub::default(),
            changes: tokio::sync::watch::channel(0).0,
        }))
    }

    /// 节点配置可能变了：之后会按库里的最新数据给所有在线节点重新生成配置，没变的节点不受影响。
    /// 改完数据（事务提交后）调用一次即可，不用指明是哪些节点。
    pub fn nodes_changed(&self) {
        self.changes.send_modify(|n| *n += 1);
    }

    /// 数据变动计数，变了说明有缓存要重读。
    pub fn changes_version(&self) -> u64 {
        *self.changes.borrow()
    }

    pub fn subscribe_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }
}

impl Deref for AppState {
    type Target = Inner;

    fn deref(&self) -> &Inner {
        &self.0
    }
}
