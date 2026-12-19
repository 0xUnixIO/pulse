//! 用户组：组里的成员自动获得组内入站的授权（user_inbounds 里带 group_id 的记录）。

use std::collections::{BTreeSet, HashMap};

use base64::Engine;
use chrono::Utc;
use sqlx::PgConnection;

use crate::http::auth::random_hex;
use crate::model::{Inbound, UserInbound};

/// 随机凭据：SS2022 是对应长度的随机密钥，其余是随机串。
pub fn new_secret(protocol: &str, method: &str) -> String {
    if protocol == "shadowsocks" && method.starts_with("2022-") {
        let len = if method == "2022-blake3-aes-128-gcm" { 16 } else { 32 };
        let key: Vec<u8> = (0..len).map(|_| rand::random::<u8>()).collect();
        return base64::engine::general_purpose::STANDARD.encode(key);
    }
    random_hex(12)
}

/// 按组的入站列表重建某成员来自该组的授权，记录 id 尽量不变。返回涉及的节点。
pub async fn sync_member(tx: &mut PgConnection, group_id: &str, user_id: &str, inbound_ids: &[String]) -> sqlx::Result<BTreeSet<String>> {
    let existing = UserInbound::select(&mut *tx, "user_id = $1 AND group_id = $2 ORDER BY created_at, id", &[user_id, group_id]).await?;
    let old_ids: HashMap<&str, &str> = existing.iter().map(|a| (a.inbound_id.as_str(), a.id.as_str())).collect();
    let old_inbounds: Vec<String> = existing.iter().map(|a| a.inbound_id.clone()).collect();
    let mut affected: BTreeSet<String> =
        sqlx::query_scalar("SELECT DISTINCT node_id FROM inbounds WHERE id = ANY($1)").bind(&old_inbounds).fetch_all(&mut *tx).await?.into_iter().collect();
    sqlx::query("DELETE FROM user_inbounds WHERE user_id = $1 AND group_id = $2").bind(user_id).bind(group_id).execute(&mut *tx).await?;
    // 组的入站列表可能有重复 id，不去重会给同一入站建两条授权
    let mut seen = BTreeSet::new();
    for ib_id in inbound_ids {
        if !seen.insert(ib_id.as_str()) {
            continue;
        }
        let Some(ib) = Inbound::get(&mut *tx, ib_id).await? else { continue };
        let id = old_ids.get(ib_id.as_str()).map_or_else(crate::ids::next_string, |s| s.to_string());
        sqlx::query(
            "INSERT INTO user_inbounds (id, user_id, inbound_id, created_at, group_id) VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (id) DO UPDATE SET user_id = excluded.user_id, inbound_id = excluded.inbound_id, group_id = excluded.group_id",
        )
        .bind(&id)
        .bind(user_id)
        .bind(ib_id)
        .bind(crate::time::format(Utc::now()))
        .bind(group_id)
        .execute(&mut *tx)
        .await?;
        affected.insert(ib.node_id);
    }
    Ok(affected)
}

/// 让用户退出一个组，收回来自这个组的授权。返回是否收回了授权。
pub async fn remove_member(tx: &mut PgConnection, user_id: &str, group_id: &str) -> sqlx::Result<bool> {
    sqlx::query("DELETE FROM user_group_members WHERE group_id = $1 AND user_id = $2").bind(group_id).bind(user_id).execute(&mut *tx).await?;
    let n = sqlx::query("DELETE FROM user_inbounds WHERE user_id = $1 AND group_id = $2").bind(user_id).bind(group_id).execute(&mut *tx).await?.rows_affected();
    Ok(n > 0)
}

/// 把用户所在的组调成 group_ids：新组加入并授权，不在列表里的组退出并收回授权。不存在的组跳过。返回授权是否有变。
pub async fn set_memberships(tx: &mut PgConnection, user_id: &str, group_ids: &[String]) -> sqlx::Result<bool> {
    let current: Vec<String> =
        sqlx::query_scalar("SELECT group_id FROM user_group_members WHERE user_id = $1 ORDER BY group_id").bind(user_id).fetch_all(&mut *tx).await?;
    let mut changed = false;
    for gid in current.iter().filter(|g| !group_ids.contains(g)) {
        changed |= remove_member(tx, user_id, gid).await?;
    }
    let added: Vec<String> = group_ids.iter().filter(|g| !current.contains(g)).cloned().collect();
    changed |= !add_member(tx, user_id, &added).await?.is_empty();
    Ok(changed)
}

/// 把用户加进这些组（已在组里的不重复加），并同步各组的授权。不存在的组跳过。返回涉及的节点。
pub async fn add_member(tx: &mut PgConnection, user_id: &str, group_ids: &[String]) -> sqlx::Result<BTreeSet<String>> {
    let mut affected = BTreeSet::new();
    for gid in group_ids {
        let inbounds: Option<String> =
            sqlx::query_scalar("SELECT COALESCE(inbound_ids, '') FROM user_groups WHERE id = $1").bind(gid).fetch_optional(&mut *tx).await?;
        let Some(inbounds) = inbounds else { continue };
        sqlx::query("INSERT INTO user_group_members (group_id, user_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
            .bind(gid)
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        affected.extend(sync_member(tx, gid, user_id, &super::split_ids(&inbounds)).await?);
    }
    Ok(affected)
}
