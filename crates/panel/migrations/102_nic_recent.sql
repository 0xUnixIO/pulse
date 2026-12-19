-- 落地节点上、经中转来的账号最近几分钟的实测字节。中转节点入账时按同一时段的这些量，
-- 把它那一跳的网卡字节分给用户计费。只留半小时，不备份。
CREATE TABLE IF NOT EXISTS nic_recent (
    at timestamptz NOT NULL DEFAULT now(),
    node_id text NOT NULL,
    tag text NOT NULL,
    subject text NOT NULL,
    bytes bigint NOT NULL,
    up bigint NOT NULL DEFAULT 0,
    payload bigint NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS nic_recent_line ON nic_recent (node_id, tag, at);
CREATE INDEX IF NOT EXISTS nic_recent_at ON nic_recent (at);
