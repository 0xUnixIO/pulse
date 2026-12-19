-- 外部端口转发（如 zf）的出口地址。从这些地址来的 TCP 连接和 UDP 包可以带 PROXY v2 头，
-- 节点按头里的地址记用户的真实来源（在线设备、访问日志）。只用于 Shadowsocks 入站。
ALTER TABLE inbounds ADD COLUMN forwarders text[] NOT NULL DEFAULT '{}';
