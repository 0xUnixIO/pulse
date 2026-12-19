-- 节点长连接（Rust 面板新增）。Go 面板不认识这些表，回滚时不受影响。

-- 用量游标：节点上报的是进程启动以来的累计值，面板记下上一份累计值算增量。
-- 与用量入账在同一事务里更新，面板重启、重复或迟到的报告都不会多算漏算。
CREATE TABLE node_usage_cursor (
    node_id    text PRIMARY KEY,
    -- 节点数据面启动时间（Unix 毫秒），变了说明计数器从零重新开始
    started_at bigint NOT NULL,
    seq        bigint NOT NULL,
    -- {"accounts": {"用户名\t入站": [上行, 下行]}, "listeners": {"标签": [上行, 下行]}}
    counters   jsonb NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);

-- 节点当前生效的配置，重连时据此判断要不要重新下发。
CREATE TABLE node_config_state (
    node_id    text PRIMARY KEY,
    revision   bigint NOT NULL,
    -- 配置内容（不含版本号和用户余量）的 SHA-256
    digest     text NOT NULL,
    applied_at timestamptz NOT NULL DEFAULT now()
);

-- 下发给节点的配置版本号，只增不减。
CREATE SEQUENCE node_config_revision_seq;

-- 节点最近一次连面板时的来源地址：中转节点经它转给落地节点，落地据此信任 PROXY 头。
CREATE TABLE node_link_peers (
    node_id    text PRIMARY KEY,
    ip         text NOT NULL,
    seen_at    timestamptz NOT NULL DEFAULT now()
);

-- 面板统一申请的 TLS 证书，一个域名一张，随配置下发给需要的节点。
CREATE TABLE tls_certificates (
    name      text PRIMARY KEY,
    chain     text NOT NULL,
    key       text NOT NULL,
    not_after timestamptz NOT NULL,
    issued_at timestamptz NOT NULL DEFAULT now()
);
