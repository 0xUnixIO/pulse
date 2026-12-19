-- 入站（线路）的每用户高速额度：每个用户在这条线路上能全速用掉 user_burst_mb（MiB，上行 + 下行），
-- 之后限为 user_burst_mbps，不用时按这个速度回补。两个都空表示不启用。
-- 直连线路由本节点执行，中转线路由落地执行。额度的余量在节点内存里，不入库。
ALTER TABLE inbounds
    ADD COLUMN user_burst_mb integer CHECK (user_burst_mb BETWEEN 1 AND 100000000),
    ADD COLUMN user_burst_mbps integer CHECK (user_burst_mbps BETWEEN 1 AND 100000),
    ADD CONSTRAINT inbounds_user_burst_both CHECK ((user_burst_mb IS NULL) = (user_burst_mbps IS NULL));
