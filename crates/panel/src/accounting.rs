//! 用量入账：节点每 30 秒报一次累计值，这里算出增量，按线路倍率记进账本 `usage_daily`。
//!
//! 账本是用户用量唯一的存放处：按天、节点、用户、入站各一行，计费和实测在同一行。
//! 用户的已用流量（额度、用户页、订阅、Grafana）都是账本求和，用户表上不再存累计值；
//! 账本只记本周期，重置流量时清掉。节点自己的总流量由节点直接报给 Grafana，面板不存。
//!
//! 计费只有一个规则：
//! - 原始流量 = 用户连接在这台机器网卡上实际收发的字节（上传 + 下载，含包头、重传、握手、加密封装）；
//!   计费流量 = 原始流量 × 线路倍率。上下行按代理数据的上下行比例拆开。
//! - 中转那一跳：中转节点不认识用户，它按线路记网卡字节，入账时按落地上这条线路
//!   同一时段（最近 5 分钟）各用户的实测量分给用户，乘这条中转入站的倍率计费，记在中转节点名下。
//!   落地上最近没有对应用户流量的部分（如认证失败的连接）不分给任何人。
//!
//! 节点测不了网卡时（非 Linux，只用于开发）网卡字节就按代理数据算。
//!
//! 节点的累计值和上次的游标在同一个事务里比较、入账、更新：重复或迟到的报告不会多算，
//! 面板重启不会漏算；节点进程重启后计数器从零开始（`started_at` 变化），整份都是增量。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;

use chrono::{DateTime, Utc};
use pulse_api::wire::UsageReport;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::nodecfg::{Snapshot, served_inbounds};

/// 乘线路倍率后取整（与 Go 的 `applyRate` 相同，负数按 0）。
fn apply_rate(v: i64, rate: f64) -> i64 {
    if v <= 0 {
        return 0;
    }
    let x = v as f64 * rate;
    if x >= i64::MAX as f64 { i64::MAX } else { x as i64 }
}

/// 上一份累计值，存在 `node_usage_cursor.counters`。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Counters {
    /// `用户名\t入站` → [上行, 下行]
    accounts: BTreeMap<String, [u64; 2]>,
    /// 监听器标签 → [上行, 下行]（中转、透传的字节）
    listeners: BTreeMap<String, [u64; 2]>,
    /// 网卡字节 [收, 发]：`用户名\t入站`、中转线路标签、其他（键为空）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    nic_accounts: BTreeMap<String, [u64; 2]>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    nic_lines: BTreeMap<String, [u64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nic_other: Option<[u64; 2]>,
}

impl Counters {
    fn from_report(r: &UsageReport) -> Self {
        let u = &r.usage;
        let measured = u.nic_measured;
        Self {
            accounts: u.accounts.iter().map(|a| (format!("{}\t{}", a.user, a.inbound), [a.up, a.down])).collect(),
            listeners: u.listeners.iter().map(|l| (l.tag.clone(), [l.up, l.down])).collect(),
            nic_accounts: if measured {
                u.accounts.iter().map(|a| (format!("{}\t{}", a.user, a.inbound), [a.nic.rx, a.nic.tx])).collect()
            } else {
                BTreeMap::new()
            },
            nic_lines: if measured { u.lines.iter().map(|l| (l.tag.clone(), [l.nic.rx, l.nic.tx])).collect() } else { BTreeMap::new() },
            nic_other: measured.then_some([u.other_nic.rx, u.other_nic.tx]),
        }
    }
}

/// 累计值的增量；比上次小说明计数器重来过，整份算增量。
fn delta(now: u64, before: Option<&[u64; 2]>, i: usize) -> i64 {
    let prev = before.map_or(0, |b| b[i]);
    let d = if now >= prev { now - prev } else { now };
    i64::try_from(d).unwrap_or(i64::MAX)
}

/// 账本 `usage_daily` 的一行增量。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LedgerRow {
    pub username: String,
    /// `user`：用户连接在这台机器上的字节；`relay`：分到的中转那一跳。
    pub kind: &'static str,
    /// 账号的入站标签；中转分摊行是线路标签。
    pub inbound: String,
    /// 原始流量（实测，不乘倍率）。
    pub up: i64,
    pub down: i64,
    /// 计费流量（× 线路倍率）。
    pub billed_up: i64,
    pub billed_down: i64,
    /// 代理数据。
    pub payload: i64,
}

impl LedgerRow {
    /// 按实测记一行：原始 = 实测字节，按代理数据的上下行比例拆开；计费再乘线路倍率。
    #[allow(clippy::too_many_arguments)]
    fn measured(username: &str, kind: &'static str, inbound: &str, bytes: i64, payload_up: i64, payload_down: i64, rate: f64, payload: i64) -> Self {
        let (up, down) = split(bytes, payload_up, payload_down);
        Self {
            username: username.into(),
            kind,
            inbound: inbound.into(),
            up,
            down,
            billed_up: apply_rate(up, rate),
            billed_down: apply_rate(down, rate),
            payload,
        }
    }
}

/// 一个用户这次的增量（各行之和），记到用户表上。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserDelta {
    pub up: i64,
    pub down: i64,
    pub raw_up: i64,
    pub raw_down: i64,
}

impl UserDelta {
    fn add(&mut self, r: &LedgerRow) {
        self.up = self.up.saturating_add(r.billed_up);
        self.down = self.down.saturating_add(r.billed_down);
        self.raw_up = self.raw_up.saturating_add(r.up);
        self.raw_down = self.raw_down.saturating_add(r.down);
    }
}

/// 把实测总字节按代理数据的上下行比例拆成上行、下行；没有代理数据时各一半。
fn split(total: i64, up: i64, down: i64) -> (i64, i64) {
    let total = total.max(0);
    let sum = i128::from(up.max(0)) + i128::from(down.max(0));
    let u = if sum > 0 { i64::try_from(i128::from(total) * i128::from(up.max(0)) / sum).unwrap_or(total) } else { total / 2 };
    (u, total - u)
}

/// 入账结果。
#[derive(Debug, Default, PartialEq)]
pub struct Applied {
    /// 重复或过期的报告，什么都没做。
    pub duplicate: bool,
    pub users: BTreeMap<String, UserDelta>,
    /// 这次刚用完流量的用户 id：要重新下发配置（把他们去掉），开了自动开始下一期的先开始。
    pub newly_limited: Vec<String>,
    /// 这次写进账本的行。
    pub rows: Vec<LedgerRow>,
}

/// 把一份用量报告记账。`snap` 用来查入站倍率和中转线路。
pub async fn apply(db: &PgPool, snap: &Snapshot, node_id: &str, report: &UsageReport, now: DateTime<Utc>) -> sqlx::Result<Applied> {
    let mut tx = db.begin().await?;
    let cursor: Option<(i64, i64, sqlx::types::Json<Counters>)> =
        sqlx::query_as("SELECT started_at, seq, counters FROM node_usage_cursor WHERE node_id = $1 FOR UPDATE").bind(node_id).fetch_optional(&mut *tx).await?;
    let started_at = i64::try_from(report.usage.started_at).unwrap_or(i64::MAX);
    let seq = i64::try_from(report.seq).unwrap_or(i64::MAX);
    let empty = Counters::default();
    let before = match &cursor {
        Some((s, q, _)) if *s == started_at && seq <= *q => {
            return Ok(Applied { duplicate: true, ..Default::default() });
        }
        Some((s, _, c)) if *s == started_at => &c.0,
        // 节点重启过（或第一次报告）：计数器从零开始
        _ => &empty,
    };

    let usage = &report.usage;
    let measured = usage.nic_measured;
    let served = served_inbounds(snap, node_id);
    let rates: HashMap<&str, f64> = served.iter().map(|(tag, ib)| (tag.as_str(), if ib.traffic_rate > 0.0 { ib.traffic_rate } else { 1.0 })).collect();
    // 经中转来的账号（入站在别的节点上）：记下最近的实测量，中转节点据此分摊它那一跳
    let relayed: HashSet<&str> = served.iter().filter(|(_, ib)| ib.node_id != node_id).map(|(tag, _)| tag.as_str()).collect();
    let mut out = Applied::default();
    let mut recent: Vec<(String, String, i64, i64, i64)> = Vec::new();
    for a in &usage.accounts {
        let key = format!("{}\t{}", a.user, a.inbound);
        let prev = before.accounts.get(&key);
        let (up, down) = (delta(a.up, prev, 0), delta(a.down, prev, 1));
        let payload = up.saturating_add(down);
        // 网卡字节（上传 + 下载）；测不了网卡时就是代理数据
        let bytes = if measured {
            let prev = before.nic_accounts.get(&key);
            delta(a.nic.rx, prev, 0).saturating_add(delta(a.nic.tx, prev, 1))
        } else {
            payload
        };
        if payload == 0 && bytes == 0 {
            continue;
        }
        if bytes > 0 && relayed.contains(a.inbound.as_str()) {
            recent.push((a.user.clone(), a.inbound.clone(), bytes, up, payload));
        }
        let rate = rates.get(a.inbound.as_str()).copied().unwrap_or(1.0);
        out.rows.push(LedgerRow::measured(&a.user, "user", &a.inbound, bytes, up, down, rate, payload));
    }
    let mut lines: Vec<(&str, i64)> = Vec::new();
    for l in &usage.lines {
        let prev = before.nic_lines.get(&l.tag);
        let bytes = delta(l.nic.rx, prev, 0).saturating_add(delta(l.nic.tx, prev, 1));
        if bytes > 0 {
            lines.push((l.tag.as_str(), bytes));
        }
    }

    // 中转这一跳：按落地上同一线路最近 5 分钟各用户的实测量分给用户，乘这条中转入站的倍率。
    // 落地上最近没有对应用户流量的部分（如认证失败的连接）不分给任何人。
    if !lines.is_empty() {
        let info = crate::nodecfg::relay_lines(snap, node_id);
        for (tag, bytes) in lines {
            let Some((rate, landing)) = info.get(tag) else { continue };
            let weights: Vec<(String, i64, i64, i64)> = sqlx::query_as(
                "SELECT u.username, SUM(r.bytes)::int8, SUM(r.up)::int8, SUM(r.payload)::int8
                 FROM nic_recent r JOIN users u ON u.id = r.subject
                 WHERE r.node_id = $1 AND r.tag = $2 AND r.at >= now() - interval '5 minutes'
                 GROUP BY u.username ORDER BY u.username",
            )
            .bind(landing)
            .bind(tag)
            .fetch_all(&mut *tx)
            .await?;
            let total: i128 = weights.iter().map(|w| i128::from(w.1.max(0))).sum();
            if total <= 0 {
                continue;
            }
            for (user, b, w_up, w_payload) in weights {
                let share = i64::try_from(i128::from(bytes) * i128::from(b.max(0)) / total).unwrap_or(0);
                if share > 0 {
                    out.rows.push(LedgerRow::measured(&user, "relay", tag, share, w_up, w_payload.saturating_sub(w_up), *rate, 0));
                }
            }
        }
    }
    for r in &out.rows {
        out.users.entry(r.username.clone()).or_default().add(r);
    }

    let day = crate::time::day(now);
    // 先按 id 顺序锁住涉及的用户行：同一个用户同时从几个节点入账时排队进行，
    // 跨过额度的那一次一定看得到之前所有的账（续费、重置也锁同一行）。
    let names: Vec<&str> = out.users.keys().map(String::as_str).collect();
    if !names.is_empty() {
        sqlx::query("SELECT id FROM users WHERE username = ANY($1) ORDER BY id FOR UPDATE").bind(&names).execute(&mut *tx).await?;
        sqlx::query("UPDATE users SET online_at = $2 WHERE username = ANY($1)").bind(&names).bind(crate::time::format(now)).execute(&mut *tx).await?;
    }
    write_ledger(&mut tx, node_id, &day, &out.rows).await?;
    write_recent(&mut tx, node_id, &recent).await?;
    if !names.is_empty() {
        // 已用流量就是账本求和
        let rows: Vec<(String, String, i64, i64)> = sqlx::query_as(
            "SELECT u.id, u.username, COALESCE(u.traffic_limit_bytes, 0), COALESCE(SUM(d.billed_up + d.billed_down), 0)::int8
             FROM users u LEFT JOIN usage_daily d ON d.user_id = u.id
             WHERE u.username = ANY($1) GROUP BY u.id ORDER BY u.id",
        )
        .bind(&names)
        .fetch_all(&mut *tx)
        .await?;
        for (id, name, limit, used) in rows {
            let added = out.users.get(&name).map_or(0, |d| d.up.saturating_add(d.down));
            if limit > 0 && used >= limit && used - added < limit {
                out.newly_limited.push(id);
            }
        }
    }
    sqlx::query(
        "INSERT INTO node_usage_cursor (node_id, started_at, seq, counters, updated_at) VALUES ($1, $2, $3, $4, now())
         ON CONFLICT (node_id) DO UPDATE SET started_at = excluded.started_at, seq = excluded.seq, counters = excluded.counters, updated_at = now()",
    )
    .bind(node_id)
    .bind(started_at)
    .bind(seq)
    .bind(sqlx::types::Json(Counters::from_report(report)))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(out)
}

/// 把这次的各行加到账本里（按天、节点、用户、类型、入站累加）。
async fn write_ledger(tx: &mut sqlx::PgConnection, node_id: &str, day: &str, rows: &[LedgerRow]) -> sqlx::Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let text = |f: fn(&LedgerRow) -> String| rows.iter().map(f).collect::<Vec<String>>();
    let num = |f: fn(&LedgerRow) -> i64| rows.iter().map(f).collect::<Vec<i64>>();
    sqlx::query(
        "INSERT INTO usage_daily (date, node_id, user_id, kind, inbound, up_bytes, down_bytes, billed_up, billed_down, payload_bytes)
         SELECT $1, $2, u.id, d.kind, d.inbound, d.up, d.down, d.billed_up, d.billed_down, d.payload
         FROM UNNEST($3::text[], $4::text[], $5::text[], $6::int8[], $7::int8[], $8::int8[], $9::int8[], $10::int8[])
              AS d(username, kind, inbound, up, down, billed_up, billed_down, payload)
         JOIN users u ON u.username = d.username
         ON CONFLICT (date, node_id, user_id, kind, inbound) DO UPDATE SET
            up_bytes = usage_daily.up_bytes + excluded.up_bytes, down_bytes = usage_daily.down_bytes + excluded.down_bytes,
            billed_up = usage_daily.billed_up + excluded.billed_up, billed_down = usage_daily.billed_down + excluded.billed_down,
            payload_bytes = usage_daily.payload_bytes + excluded.payload_bytes",
    )
    .bind(day)
    .bind(node_id)
    .bind(text(|r| r.username.clone()))
    .bind(text(|r| r.kind.to_string()))
    .bind(text(|r| r.inbound.clone()))
    .bind(num(|r| r.up))
    .bind(num(|r| r.down))
    .bind(num(|r| r.billed_up))
    .bind(num(|r| r.billed_down))
    .bind(num(|r| r.payload))
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// 记下经中转来的账号这次的实测量（中转分摊的权重），顺手清掉半小时前的。
async fn write_recent(tx: &mut sqlx::PgConnection, node_id: &str, rows: &[(String, String, i64, i64, i64)]) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM nic_recent WHERE at < now() - interval '30 minutes'").execute(&mut *tx).await?;
    if rows.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO nic_recent (node_id, tag, subject, bytes, up, payload)
         SELECT $1, d.tag, u.id, d.bytes, d.up, d.payload
         FROM UNNEST($2::text[], $3::text[], $4::int8[], $5::int8[], $6::int8[]) AS d(username, tag, bytes, up, payload)
         JOIN users u ON u.username = d.username",
    )
    .bind(node_id)
    .bind(rows.iter().map(|r| r.0.clone()).collect::<Vec<_>>())
    .bind(rows.iter().map(|r| r.1.clone()).collect::<Vec<_>>())
    .bind(rows.iter().map(|r| r.2).collect::<Vec<_>>())
    .bind(rows.iter().map(|r| r.3).collect::<Vec<_>>())
    .bind(rows.iter().map(|r| r.4).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// 用户此刻的连接数和设备数（来源 IP 去重），跨所有在线节点汇总后写回用户表。
#[derive(Default)]
pub struct Live {
    /// 节点 → 用户名 → (连接数, 来源地址)
    nodes: HashMap<String, HashMap<String, (u32, HashSet<IpAddr>)>>,
    /// 上次写库的值，只写有变化的。
    written: HashMap<String, (i64, i64)>,
}

impl Live {
    /// 记下节点最新一份报告里的在线情况。
    pub fn update(&mut self, node_id: &str, report: &UsageReport) {
        let mut users: HashMap<String, (u32, HashSet<IpAddr>)> = HashMap::new();
        for a in &report.usage.accounts {
            let e = users.entry(a.user.clone()).or_default();
            e.0 += a.connections;
            e.1.extend(a.sources.iter().copied());
        }
        self.nodes.insert(node_id.to_string(), users);
    }

    /// 节点断开：它上面的连接不再算。
    pub fn remove(&mut self, node_id: &str) {
        self.nodes.remove(node_id);
    }

    /// 汇总并返回要写库的变化：用户名 → (连接数, 设备数)。之前有、现在没有的记 0。
    pub fn changes(&mut self) -> Vec<(String, i64, i64)> {
        let mut now: HashMap<&str, (i64, HashSet<IpAddr>)> = HashMap::new();
        for users in self.nodes.values() {
            for (name, (conns, ips)) in users {
                let e = now.entry(name.as_str()).or_default();
                e.0 += i64::from(*conns);
                e.1.extend(ips.iter().copied());
            }
        }
        let mut out = vec![];
        let mut next = HashMap::new();
        for (name, (conns, ips)) in now {
            let v = (conns, ips.len() as i64);
            if v != (0, 0) {
                next.insert(name.to_string(), v);
            }
        }
        for (name, v) in &next {
            if self.written.get(name) != Some(v) {
                out.push((name.clone(), v.0, v.1));
            }
        }
        for name in self.written.keys() {
            if !next.contains_key(name) {
                out.push((name.clone(), 0, 0));
            }
        }
        self.written = next;
        out
    }
}

/// 把在线情况写回用户表。
pub async fn write_live(db: &PgPool, changes: &[(String, i64, i64)]) -> sqlx::Result<()> {
    if changes.is_empty() {
        return Ok(());
    }
    let names: Vec<&str> = changes.iter().map(|c| c.0.as_str()).collect();
    let conns: Vec<i64> = changes.iter().map(|c| c.1).collect();
    let devices: Vec<i64> = changes.iter().map(|c| c.2).collect();
    sqlx::query(
        "UPDATE users u SET connections = d.conns, devices = d.devices
         FROM UNNEST($1::text[], $2::int8[], $3::int8[]) AS d(username, conns, devices) WHERE u.username = d.username",
    )
    .bind(&names)
    .bind(&conns)
    .bind(&devices)
    .execute(db)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulse_api::report::{AccountUsage, Usage};

    #[test]
    fn rates_and_splits() {
        assert_eq!(apply_rate(1000, 0.5), 500);
        assert_eq!(apply_rate(3, 0.2), 0);
        assert_eq!(apply_rate(-5, 2.0), 0);
        assert_eq!(apply_rate(i64::MAX, 2.0), i64::MAX);
        assert_eq!(split(1000, 100, 300), (250, 750));
        assert_eq!(split(1001, 0, 0), (500, 501));
    }

    #[test]
    fn deltas_survive_counter_restarts() {
        assert_eq!(delta(150, Some(&[100, 0]), 0), 50);
        assert_eq!(delta(30, Some(&[100, 0]), 0), 30);
        assert_eq!(delta(30, None, 0), 30);
    }

    fn report(accounts: &[(&str, u32, &[&str])]) -> UsageReport {
        UsageReport {
            seq: 1,
            usage: Usage {
                accounts: accounts
                    .iter()
                    .map(|(u, c, ips)| AccountUsage {
                        user: u.to_string(),
                        inbound: "in".into(),
                        up: 0,
                        down: 0,
                        connections: *c,
                        sources: ips.iter().map(|i| i.parse().unwrap()).collect(),
                        nic: Default::default(),
                    })
                    .collect(),
                ..Default::default()
            },
        }
    }

    #[test]
    fn live_counts_are_merged_across_nodes() {
        let mut live = Live::default();
        live.update("a", &report(&[("alice", 2, &["1.1.1.1"]), ("bob", 1, &["2.2.2.2"])]));
        live.update("b", &report(&[("alice", 1, &["1.1.1.1", "3.3.3.3"])]));
        let mut c = live.changes();
        c.sort();
        assert_eq!(c, [("alice".to_string(), 3, 2), ("bob".to_string(), 1, 1)]);
        assert!(live.changes().is_empty(), "没变化就不写");
        live.remove("a");
        let mut c = live.changes();
        c.sort();
        assert_eq!(c, [("alice".to_string(), 1, 2), ("bob".to_string(), 0, 0)]);
    }
}
