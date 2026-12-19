-- 清理 Go 面板留下、Rust 面板不再读写的表和列（2026-12-18，用户确认不再回滚到 Go 或上一版）。
-- 之后线上库里只有 Rust 面板在用的东西。

-- 已删功能（IP 哨兵、节点在线率、测速、延迟采样、路由规则、出站、入站组、审计规则）和 103 之前的旧用量表
DROP TABLE IF EXISTS
    user_node_daily_usage, nic_daily_usage, node_daily_usage,
    inbound_group_members, inbound_groups,
    ip_sentinel_runs, ip_sentinel_configs,
    node_check_results, node_latency_samples, node_speedtest, node_uptime_log, traceroute_snapshots,
    route_rules, outbounds, audit_rules, backup_settings, hosts_bak_20261027;

-- 104 起停用的累计值：已用流量只认账本 usage_daily，节点流量由节点直接报给监控
ALTER TABLE users
    DROP COLUMN IF EXISTS upload_bytes, DROP COLUMN IF EXISTS download_bytes, DROP COLUMN IF EXISTS used_bytes,
    DROP COLUMN IF EXISTS raw_upload_bytes, DROP COLUMN IF EXISTS raw_download_bytes;
ALTER TABLE nodes DROP COLUMN IF EXISTS upload_bytes, DROP COLUMN IF EXISTS download_bytes, DROP COLUMN IF EXISTS tls_mode;
ALTER TABLE user_inbounds DROP COLUMN IF EXISTS synced_upload_bytes, DROP COLUMN IF EXISTS synced_download_bytes;

-- Reality 和本地证书路径：只支持 AnyTLS 和 SS2022，证书由面板统一申请下发
ALTER TABLE hosts DROP COLUMN IF EXISTS reality_public_key, DROP COLUMN IF EXISTS reality_short_id, DROP COLUMN IF EXISTS reality_spider_x;
ALTER TABLE inbounds
    DROP COLUMN IF EXISTS reality_private_key, DROP COLUMN IF EXISTS reality_public_key, DROP COLUMN IF EXISTS reality_handshake_addr,
    DROP COLUMN IF EXISTS reality_short_id, DROP COLUMN IF EXISTS tls_cert_path, DROP COLUMN IF EXISTS tls_key_path;

-- 中转目标只指落地入站：中转机原样转发 TLS，不再用落地上某个用户的 SS 凭据。
-- 旧值 nodeib:<落地入站>:<凭据> 去掉凭据；指向已删出站表的旧 id 改为直连。
UPDATE inbounds SET outbound_id = 'nodeib:' || split_part(outbound_id, ':', 2) WHERE outbound_id LIKE 'nodeib:%:%';
UPDATE inbounds SET outbound_id = '' WHERE outbound_id IS NOT NULL AND outbound_id <> '' AND outbound_id NOT LIKE 'nodeib:%';
