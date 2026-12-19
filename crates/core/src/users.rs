//! 用户、计量与限制。
//!
//! 每条代理连接在开始时取一张 [`Lease`]，结束时归还；计数、限速、连接数、设备数和余量都挂在它上面。
//! 配置更新时，没变的用户和账号沿用原对象，计数不清零，已有连接不受影响。

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};
use std::time::Duration;

use parking_lot::Mutex;
use pulse_api::config::UserLimits;
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dir {
    /// 客户端到目标。
    Up,
    /// 目标到客户端。
    Down,
}

/// 一个用户在一个入站上的累计量。账号换了凭据或被删再加回来，也沿用同一份。
#[derive(Default)]
pub(crate) struct Counters {
    pub up: AtomicU64,
    pub down: AtomicU64,
    pub connections: AtomicU32,
    pub sources: Mutex<HashMap<IpAddr, u32>>,
    /// 这个账号的连接在本机网卡上的字节。
    pub nic: Arc<crate::nic::NicCounters>,
}

pub(crate) struct UserState {
    pub name: Arc<str>,
    limits: Mutex<UserLimits>,
    up: Limiter,
    down: Limiter,
    connections: AtomicU32,
    devices: Mutex<HashMap<IpAddr, u32>>,
    /// `u64::MAX` 表示不限。
    budget: AtomicU64,
    used: AtomicU64,
    kick: Mutex<CancellationToken>,
}

impl UserState {
    pub fn new(name: &str, limits: &UserLimits) -> Arc<Self> {
        let u = Arc::new(Self {
            name: name.into(),
            limits: Mutex::new(UserLimits::default()),
            up: Limiter::default(),
            down: Limiter::default(),
            connections: AtomicU32::new(0),
            devices: Mutex::default(),
            budget: AtomicU64::new(u64::MAX),
            used: AtomicU64::new(0),
            kick: Mutex::default(),
        });
        u.update(limits);
        u
    }

    /// 应用新的限制。余量的值变了才重新计数，面板重复下发同一个值不会放宽。
    pub fn update(&self, limits: &UserLimits) {
        let mut cur = self.limits.lock();
        self.up.set_rate(limits.speed.unwrap_or(0));
        self.down.set_rate(limits.speed.unwrap_or(0));
        if cur.budget != limits.budget {
            self.used.store(0, Release);
            self.budget.store(limits.budget.unwrap_or(u64::MAX), Release);
        }
        *cur = limits.clone();
        drop(cur);
        if self.exhausted() {
            self.kick();
        }
    }

    /// 断开这个用户当前的所有连接，返回当时是否有连接。之后的新连接照常接受（除非余量用完）。
    pub fn kick(&self) -> bool {
        let had = self.connections() > 0;
        std::mem::take(&mut *self.kick.lock()).cancel();
        had
    }

    pub fn connections(&self) -> u32 {
        self.connections.load(Acquire)
    }

    fn exhausted(&self) -> bool {
        self.used.load(Acquire) >= self.budget.load(Acquire)
    }

    pub(crate) fn charge_budget(&self, weighted: u64) {
        let budget = self.budget.load(Acquire);
        if budget == u64::MAX {
            return;
        }
        let before = self.used.fetch_add(weighted, AcqRel);
        if before < budget && before + weighted >= budget {
            self.kick();
        }
    }
}

/// 用户在某个入站上的身份。凭据变更或被删除时作废，已建立的连接随之断开；只改线路倍率时原地更新，连接不断。
pub(crate) struct Account {
    pub user: Arc<UserState>,
    pub inbound: Arc<str>,
    pub counters: Arc<Counters>,
    /// 线路倍率，f64 的位
    weight: AtomicU64,
    /// 这个入站给每个用户的限速，与用户自己的限速同时生效。
    up: Limiter,
    down: Limiter,
    /// 这个入站给每个用户的高速额度，上行、下行合计扣。
    burst: Limiter,
    gone: CancellationToken,
}

/// 入站给每个用户的限制。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LineLimits {
    /// 限速，上行、下行各自，字节每秒；0 不限。
    pub speed: u64,
    /// 高速额度 (容量 字节, 用完后的速度 字节每秒)：能全速用掉容量这么多，之后限为这个速度，并按它回补。
    pub burst: Option<(u64, u64)>,
}

impl Account {
    /// `weight` 是线路倍率：这个账号的网卡实测字节乘它扣用户余量。`limits` 是入站给每个用户的限速和高速额度。
    pub fn new(user: Arc<UserState>, inbound: Arc<str>, counters: Arc<Counters>, weight: f64, limits: LineLimits) -> Arc<Self> {
        counters.nic.bill_to(&user, weight);
        let a = Self {
            user,
            inbound,
            counters,
            weight: AtomicU64::new(weight.to_bits()),
            up: Limiter::default(),
            down: Limiter::default(),
            burst: Limiter::default(),
            gone: CancellationToken::new(),
        };
        a.set_limits(limits);
        Arc::new(a)
    }

    /// 换入站的限速和高速额度：之后的数据按新规则放行，已建立的连接照常，已用掉的额度保留。
    pub fn set_limits(&self, limits: LineLimits) {
        self.up.set_rate(limits.speed);
        self.down.set_rate(limits.speed);
        match limits.burst {
            Some((bytes, rate)) if bytes > 0 && rate > 0 => self.burst.set(rate, Duration::from_secs_f64(bytes as f64 / rate as f64)),
            _ => self.burst.set_rate(0),
        }
    }

    /// 高速额度的 (容量, 此刻还剩多少)，字节；入站没设时是 `None`。剩 0 表示正按用完后的速度限速。
    pub fn burst(&self) -> Option<(u64, u64)> {
        self.burst.level()
    }

    /// 换线路倍率：之后的流量按新倍率扣，已建立的连接照常。
    pub fn set_weight(&self, weight: f64) {
        self.weight.store(weight.to_bits(), Relaxed);
        self.counters.nic.bill_to(&self.user, weight);
    }

    pub fn retire(&self) {
        self.gone.cancel();
    }

    pub fn weight(&self) -> f64 {
        f64::from_bits(self.weight.load(Relaxed))
    }

    /// 给整条客户端连接用：账号作废或用户此刻之后被踢时完成。
    pub fn ended_for_session(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
        let gone = self.gone.clone();
        let kick = self.user.kick.lock().clone();
        async move {
            tokio::select! {
                _ = gone.cancelled_owned() => {}
                _ = kick.cancelled_owned() => {}
            }
        }
    }

    /// 检查用户限制，通过后返回租约。
    pub fn admit(self: &Arc<Self>, ip: IpAddr) -> Result<Lease, Reject> {
        let user = &self.user;
        if self.gone.is_cancelled() {
            return Err(Reject::Gone);
        }
        if user.exhausted() {
            return Err(Reject::Budget);
        }
        let limits = user.limits.lock().clone();
        let n = user.connections.fetch_add(1, AcqRel) + 1;
        if limits.connections.is_some_and(|max| n > max) {
            user.connections.fetch_sub(1, AcqRel);
            return Err(Reject::Connections);
        }
        {
            let mut d = user.devices.lock();
            let full = limits.devices.is_some_and(|max| d.len() >= max as usize);
            match d.get_mut(&ip) {
                Some(c) => *c += 1,
                None if full => {
                    drop(d);
                    user.connections.fetch_sub(1, AcqRel);
                    return Err(Reject::Devices);
                }
                None => {
                    d.insert(ip, 1);
                }
            }
        }
        *self.counters.sources.lock().entry(ip).or_default() += 1;
        self.counters.connections.fetch_add(1, AcqRel);
        let kick = user.kick.lock().clone();
        Ok(Lease { account: self.clone(), ip, kick })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Reject {
    #[error("account no longer exists")]
    Gone,
    #[error("traffic budget used up")]
    Budget,
    #[error("too many connections")]
    Connections,
    #[error("too many devices")]
    Devices,
}

/// 一条代理连接占用的名额。丢弃时归还。
pub(crate) struct Lease {
    account: Arc<Account>,
    ip: IpAddr,
    kick: CancellationToken,
}

impl Lease {
    pub fn account(&self) -> &Arc<Account> {
        &self.account
    }

    /// 用户被踢、账号作废或余量用完时返回。
    pub async fn ended(&self) {
        tokio::select! {
            _ = self.account.gone.cancelled() => {}
            _ = self.kick.cancelled() => {}
        }
    }

    #[cfg(test)]
    pub fn is_ended(&self) -> bool {
        self.account.gone.is_cancelled() || self.kick.is_cancelled()
    }

    /// 计量并按用户限速等待。在把数据交给对端之前调用。
    pub async fn charge(&self, dir: Dir, n: usize) {
        let a = &self.account;
        let (counter, line, limiter) = match dir {
            Dir::Up => (&a.counters.up, &a.up, &a.user.up),
            Dir::Down => (&a.counters.down, &a.down, &a.user.down),
        };
        counter.fetch_add(n as u64, Relaxed);
        // 余量按网卡实测扣（见 `NicCounters::add`）；测不了网卡的系统（非 Linux，只用于开发）退回按代理数据扣
        if !crate::nic::MEASURED {
            a.user.charge_budget((n as f64 * a.weight()).ceil() as u64);
        }
        line.take(n).await;
        limiter.take(n).await;
        a.burst.take(n).await;
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let a = &self.account;
        a.counters.connections.fetch_sub(1, AcqRel);
        a.user.connections.fetch_sub(1, AcqRel);
        release(&mut a.user.devices.lock(), self.ip);
        release(&mut a.counters.sources.lock(), self.ip);
    }
}

fn release(map: &mut HashMap<IpAddr, u32>, ip: IpAddr) {
    if let Some(c) = map.get_mut(&ip) {
        *c -= 1;
        if *c == 0 {
            map.remove(&ip);
        }
    }
}

/// 令牌桶（GCRA）。同一用户的所有连接共用，速度为 0 表示不限。
#[derive(Default)]
pub(crate) struct Limiter {
    rate: AtomicU64,
    /// 允许超前多少（突发量，按限速折成时间），纳秒；0 表示默认的 [`BURST`]。
    allowance: AtomicU64,
    /// 理论到达时间：按限速，已放行的数据在这个时刻之前发完。
    tat: Mutex<Option<Instant>>,
}

/// 普通限速允许的突发量，按时间计。
const BURST: Duration = Duration::from_millis(250);

impl Limiter {
    /// 普通限速：速度 `rate` 字节每秒，突发 [`BURST`]。0 不限。
    pub fn set_rate(&self, rate: u64) {
        self.set(rate, BURST);
    }

    /// 令牌桶：速度 `rate` 字节每秒，桶的容量是 `allowance` 内按这个速度能发的量。空闲时按 `rate` 回补。
    /// 改参数不清掉已经用掉的部分。
    pub fn set(&self, rate: u64, allowance: Duration) {
        let ns = u64::try_from(allowance.as_nanos()).unwrap_or(u64::MAX).max(1);
        self.allowance.store(ns, Release);
        self.rate.store(rate, Release);
    }

    /// 桶的 (容量, 余量)，字节；不限速时是 `None`。
    fn level(&self) -> Option<(u64, u64)> {
        let rate = self.rate.load(Acquire);
        if rate == 0 {
            return None;
        }
        let allowance = match self.allowance.load(Acquire) {
            0 => BURST,
            ns => Duration::from_nanos(ns),
        };
        let used = self.tat.lock().map_or(Duration::ZERO, |t| t.saturating_duration_since(Instant::now()));
        let bytes = |d: Duration| (d.as_secs_f64() * rate as f64).round() as u64;
        Some((bytes(allowance), bytes(allowance.saturating_sub(used))))
    }

    pub async fn take(&self, n: usize) {
        let rate = self.rate.load(Acquire);
        if rate == 0 || n == 0 {
            return;
        }
        let cost = Duration::from_secs_f64(n as f64 / rate as f64);
        let now = Instant::now();
        let ready_at = {
            let mut tat = self.tat.lock();
            let start = tat.map_or(now, |t| t.max(now));
            let next = start + cost;
            *tat = Some(next);
            let allowance = match self.allowance.load(Acquire) {
                0 => BURST,
                ns => Duration::from_nanos(ns),
            };
            next.checked_sub(allowance)
        };
        if let Some(t) = ready_at
            && t > now
        {
            sleep_until(t).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(limits: UserLimits) -> Arc<Account> {
        Account::new(UserState::new("alice", &limits), "in".into(), Arc::default(), 2.0, LineLimits::default())
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn connection_and_device_limits() {
        let a = account(UserLimits { connections: Some(3), devices: Some(2), ..Default::default() });
        let l1 = a.admit(ip("1.1.1.1")).unwrap();
        let _l2 = a.admit(ip("1.1.1.1")).unwrap();
        let _l3 = a.admit(ip("2.2.2.2")).unwrap();
        assert_eq!(a.admit(ip("1.1.1.1")).err(), Some(Reject::Connections));
        drop(l1);
        assert_eq!(a.admit(ip("3.3.3.3")).err(), Some(Reject::Devices));
        let _l4 = a.admit(ip("2.2.2.2")).unwrap();
        assert_eq!(a.user.connections(), 3);
        assert_eq!(a.counters.sources.lock().len(), 2);
    }

    #[test]
    fn leases_release_everything() {
        let a = account(UserLimits::default());
        let leases: Vec<_> = (0..10).map(|i| a.admit(ip(&format!("10.0.0.{i}"))).unwrap()).collect();
        assert_eq!(a.counters.connections.load(Acquire), 10);
        drop(leases);
        assert_eq!(a.user.connections(), 0);
        assert!(a.user.devices.lock().is_empty());
        assert!(a.counters.sources.lock().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn burst_level_falls_with_use_and_refills() {
        let user = UserState::new("alice", &UserLimits::default());
        let a = Account::new(user, "in".into(), Arc::default(), 1.0, LineLimits { speed: 0, burst: Some((10_000, 1000)) });
        assert_eq!(a.burst(), Some((10_000, 10_000)), "没用过是满的");
        let lease = a.admit(ip("1.1.1.1")).unwrap();
        lease.charge(Dir::Down, 4000).await;
        lease.charge(Dir::Up, 2000).await;
        assert_eq!(a.burst(), Some((10_000, 4000)), "上下行合计扣");
        tokio::time::advance(Duration::from_secs(3)).await;
        assert_eq!(a.burst(), Some((10_000, 7000)), "空闲时按限速回补");
        lease.charge(Dir::Down, 9000).await;
        assert_eq!(a.burst(), Some((10_000, 0)), "用完后剩 0");
        // 改小容量不清掉已用的部分；取消后没有额度
        tokio::time::advance(Duration::from_secs(4)).await;
        a.set_limits(LineLimits { speed: 0, burst: Some((5000, 1000)) });
        assert_eq!(a.burst(), Some((5000, 0)));
        a.set_limits(LineLimits::default());
        assert_eq!(a.burst(), None);
    }

    #[tokio::test]
    async fn budget_kicks_and_blocks_until_new_value() {
        let a = account(UserLimits { budget: Some(1000), ..Default::default() });
        let lease = a.admit(ip("1.1.1.1")).unwrap();
        lease.charge(Dir::Down, 400).await;
        lease.charge(Dir::Up, 100).await;
        // 余量按网卡实测扣：代理数据本身不扣（Linux），网卡字节 × 倍率 2 扣
        if crate::nic::MEASURED {
            assert!(!lease.is_ended());
            a.counters.nic.add(300, 199);
            assert!(!lease.is_ended(), "998 < 1000");
            a.counters.nic.add(1, 0);
        }
        assert!(lease.is_ended());
        assert_eq!(a.admit(ip("1.1.1.1")).err(), Some(Reject::Budget));
        // 同一个值重复下发不重新计数
        a.user.update(&UserLimits { budget: Some(1000), ..Default::default() });
        assert_eq!(a.admit(ip("1.1.1.1")).err(), Some(Reject::Budget));
        a.user.update(&UserLimits { budget: Some(5000), ..Default::default() });
        assert!(a.admit(ip("1.1.1.1")).is_ok());
        assert_eq!(a.counters.up.load(Acquire), 100);
        assert_eq!(a.counters.down.load(Acquire), 400);
    }

    #[tokio::test]
    async fn weight_change_applies_to_later_bytes_without_ending_leases() {
        let a = account(UserLimits { budget: Some(1000), ..Default::default() });
        let lease = a.admit(ip("1.1.1.1")).unwrap();
        a.set_weight(5.0);
        assert_eq!(a.weight(), 5.0);
        assert!(!lease.is_ended(), "只改倍率不断连接");
        // 之后的字节按新倍率扣：200 × 5 = 1000，正好用完
        if crate::nic::MEASURED {
            a.counters.nic.add(199, 0);
            assert!(!lease.is_ended(), "995 < 1000");
            a.counters.nic.add(1, 0);
        } else {
            lease.charge(Dir::Up, 200).await;
        }
        assert!(lease.is_ended());
    }

    #[tokio::test]
    async fn kick_ends_current_leases_only() {
        let a = account(UserLimits::default());
        let old = a.admit(ip("1.1.1.1")).unwrap();
        assert!(a.user.kick());
        assert!(old.is_ended());
        let new = a.admit(ip("1.1.1.1")).unwrap();
        assert!(!new.is_ended());
        a.retire();
        assert!(new.is_ended());
        assert_eq!(a.admit(ip("1.1.1.1")).err(), Some(Reject::Gone));
    }

    #[tokio::test(start_paused = true)]
    async fn inbound_speed_paces_one_account_and_changes_in_place() {
        let user = UserState::new("alice", &UserLimits::default());
        let slow = Account::new(user.clone(), "slow".into(), Arc::default(), 1.0, LineLimits { speed: 1000, burst: None });
        let fast = Account::new(user, "fast".into(), Arc::default(), 1.0, LineLimits::default());
        let (s, f) = (slow.admit(ip("1.1.1.1")).unwrap(), fast.admit(ip("1.1.1.1")).unwrap());
        // 不限速的入站不等
        let start = Instant::now();
        for _ in 0..20 {
            f.charge(Dir::Down, 100).await;
        }
        assert_eq!(start.elapsed(), Duration::ZERO);
        // 限速入站：2000 字节、每秒 1000，允许 250ms 突发；上行另算
        for _ in 0..20 {
            s.charge(Dir::Down, 100).await;
        }
        let took = start.elapsed();
        assert!(took >= Duration::from_millis(1700) && took <= Duration::from_millis(1800), "{took:?}");
        // 原地放开，连接不断
        slow.set_limits(LineLimits::default());
        let start = Instant::now();
        s.charge(Dir::Down, 1_000_000).await;
        assert!(start.elapsed() < Duration::from_millis(300));
        assert!(!s.is_ended());
    }

    #[tokio::test(start_paused = true)]
    async fn burst_runs_full_speed_then_paces_and_refills_when_idle() {
        let user = UserState::new("alice", &UserLimits::default());
        // 高速额度 10000 字节，用完后每秒 1000
        let a = Account::new(user, "in".into(), Arc::default(), 1.0, LineLimits { speed: 0, burst: Some((10_000, 1000)) });
        let l = a.admit(ip("1.1.1.1")).unwrap();
        // 额度内全速，上行、下行合计扣
        let start = Instant::now();
        for _ in 0..50 {
            l.charge(Dir::Down, 100).await;
            l.charge(Dir::Up, 100).await;
        }
        assert_eq!(start.elapsed(), Duration::ZERO);
        // 用完后按每秒 1000：再发 3000 约 3 秒
        let start = Instant::now();
        for _ in 0..30 {
            l.charge(Dir::Down, 100).await;
        }
        let took = start.elapsed();
        assert!(took >= Duration::from_millis(2900) && took <= Duration::from_millis(3100), "{took:?}");
        // 空闲 5 秒回补 5000：这 5000 立刻放行，再多就要等
        tokio::time::sleep(Duration::from_secs(5)).await;
        let start = Instant::now();
        l.charge(Dir::Down, 5000).await;
        assert_eq!(start.elapsed(), Duration::ZERO);
        l.charge(Dir::Down, 1000).await;
        let took = start.elapsed();
        assert!(took >= Duration::from_millis(950) && took <= Duration::from_millis(1050), "{took:?}");
        // 原地取消额度，连接不断
        a.set_limits(LineLimits::default());
        let start = Instant::now();
        l.charge(Dir::Down, 1_000_000).await;
        assert_eq!(start.elapsed(), Duration::ZERO);
        assert!(!l.is_ended());
    }

    #[tokio::test(start_paused = true)]
    async fn limiter_paces_to_rate() {
        let l = Limiter::default();
        l.set_rate(1000);
        let start = Instant::now();
        for _ in 0..20 {
            l.take(100).await;
        }
        // 2000 字节、每秒 1000，允许 250ms 突发
        let took = start.elapsed();
        assert!(took >= Duration::from_millis(1700) && took <= Duration::from_millis(1800), "{took:?}");
    }
}
