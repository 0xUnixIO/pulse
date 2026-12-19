-- 入站（线路）的每用户限速，Mbps；空表示不限。直连线路由本节点执行，中转线路由落地执行。
ALTER TABLE inbounds ADD COLUMN user_speed_mbps integer CHECK (user_speed_mbps BETWEEN 1 AND 100000);
