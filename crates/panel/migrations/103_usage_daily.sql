-- 用户用量账本：按天、节点、用户、入站各一行，计费和实测记在同一行。
-- 取代 user_node_daily_usage（计费明细）、nic_daily_usage（实测明细）和 node_daily_usage（节点日流量，图表已移到 Grafana）。
-- 三张旧表留着以便回滚到上一版，不再读写；确认不回滚后再删。
CREATE TABLE IF NOT EXISTS usage_daily (
    date text NOT NULL,
    node_id text NOT NULL,
    user_id text NOT NULL,
    -- user：用户连接在这台机器上的字节；relay：分到的中转那一跳（记在中转节点名下）；
    -- legacy：本表启用前的账（2026-12-18 21:10 前按"代理数据 × 2.2"记，之后按实测记），没有入站和代理数据
    kind text NOT NULL,
    inbound text NOT NULL DEFAULT '',
    -- 原始流量：网卡实测的字节（含包头、重传、握手），按代理数据的上下行比例拆成上行、下行
    up_bytes bigint NOT NULL DEFAULT 0,
    down_bytes bigint NOT NULL DEFAULT 0,
    -- 计费流量：原始流量 × 线路倍率，扣的就是它
    billed_up bigint NOT NULL DEFAULT 0,
    billed_down bigint NOT NULL DEFAULT 0,
    -- 代理数据：用户实际传的内容，不含包头和封装
    payload_bytes bigint NOT NULL DEFAULT 0,
    PRIMARY KEY (date, node_id, user_id, kind, inbound)
);
CREATE INDEX IF NOT EXISTS usage_daily_user ON usage_daily (user_id, date);

INSERT INTO usage_daily (date, node_id, user_id, kind, inbound, up_bytes, down_bytes, billed_up, billed_down)
SELECT date, node_id, user_id, 'legacy', '', COALESCE(raw_upload_bytes, 0), COALESCE(raw_download_bytes, 0),
       COALESCE(upload_bytes, 0), COALESCE(download_bytes, 0)
FROM user_node_daily_usage
ON CONFLICT DO NOTHING;
