//! 跨模块共用的业务操作（建用户、重置流量、用户组授权）。接口、支付、定时任务都走这里，规则只写一处。
//!
//! 改用户计数只用针对性的 UPDATE，不整行写回：与用量入账同时发生时不会互相覆盖，
//! 所以不需要 Go 面板那把全局用户锁。

pub mod groups;
pub mod periods;
pub mod users;

/// 逗号分隔的 id 列表（用户组的入站、套餐的用户组等）。
pub fn split_ids(s: &str) -> Vec<String> {
    s.split(',').map(str::trim).filter(|x| !x.is_empty()).map(String::from).collect()
}
