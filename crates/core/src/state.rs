//! 所有连接共用的运行状态。配置更新时整体换掉入站表，已建立的连接继续用旧对象直到结束。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;
use tokio::sync::Semaphore;

use crate::access::AccessLog;
use crate::inbound::anytls::AnytlsInbound;
use crate::inbound::nyx::NyxInbound;
use crate::inbound::shadowsocks::SsInbound;
use crate::inbound::tsubasa::TsubasaInbound;
use crate::nic::Nic;
use crate::outbound::Egress;

pub(crate) enum Inbound {
    Anytls(Arc<AnytlsInbound>),
    Nyx(Arc<NyxInbound>),
    Shadowsocks(Arc<SsInbound>),
    Tsubasa(Arc<TsubasaInbound>),
}

#[derive(Clone, Debug)]
pub(crate) struct Tuning {
    /// 双向都没有数据多久后断开。
    pub idle: Duration,
    /// UDP 会话空闲多久后回收。
    pub udp_idle: Duration,
    pub udp_sessions_per_user: u32,
}

impl Default for Tuning {
    fn default() -> Self {
        Self { idle: Duration::from_secs(300), udp_idle: Duration::from_secs(120), udp_sessions_per_user: 256 }
    }
}

pub(crate) struct Shared {
    pub egress: Egress,
    pub access: AccessLog,
    pub inbounds: ArcSwap<HashMap<Arc<str>, Inbound>>,
    pub tuning: ArcSwap<Tuning>,
    /// 节点同时处理的入站连接名额。
    pub connections: Arc<Semaphore>,
    /// 整个节点的 UDP 会话名额。
    pub udp_sessions: Arc<Semaphore>,
    /// 网卡计量。
    pub nic: Arc<Nic>,
}

impl Shared {
    pub fn new(egress: Egress, access: AccessLog, connections: usize, udp_sessions: usize) -> Self {
        Self {
            egress,
            access,
            inbounds: ArcSwap::default(),
            tuning: ArcSwap::default(),
            connections: Arc::new(Semaphore::new(connections)),
            udp_sessions: Arc::new(Semaphore::new(udp_sessions)),
            nic: Arc::default(),
        }
    }

    pub fn anytls(&self, tag: &str) -> Option<Arc<AnytlsInbound>> {
        match self.inbounds.load().get(tag)? {
            Inbound::Anytls(i) => Some(i.clone()),
            _ => None,
        }
    }

    pub fn nyx(&self, tag: &str) -> Option<Arc<NyxInbound>> {
        match self.inbounds.load().get(tag)? {
            Inbound::Nyx(i) => Some(i.clone()),
            _ => None,
        }
    }

    pub fn shadowsocks(&self, tag: &str) -> Option<Arc<SsInbound>> {
        match self.inbounds.load().get(tag)? {
            Inbound::Shadowsocks(i) => Some(i.clone()),
            _ => None,
        }
    }

    pub fn tsubasa(&self, tag: &str) -> Option<Arc<TsubasaInbound>> {
        match self.inbounds.load().get(tag)? {
            Inbound::Tsubasa(i) => Some(i.clone()),
            _ => None,
        }
    }

    pub fn idle(&self) -> Duration {
        self.tuning.load().idle
    }
}
