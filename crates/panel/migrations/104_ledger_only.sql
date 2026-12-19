-- 用户的已用流量只认账本 usage_daily：用户表上的累计值（upload_bytes、download_bytes、used_bytes、
-- raw_upload_bytes、raw_download_bytes）和节点表上的累计流量从此不再读写。
-- 先把账本对齐到用户表上的累计值，保证每个人的已用额度、计费和原始流量都不变；对不上就让迁移失败。
-- 旧列留着以便回滚到上一版（回滚前按账本重算它们，见部署说明）；确认不回滚后再删。

-- 1. Go 版的自助"用有效期换流量"清零了累计值却没删明细，重置前的旧明细还在。
--    删掉重置日之前的明细，只在删完不会比累计值少的时候删（last_traffic_reset_at 不全可靠，
--    有的是手填的，有的是续费写的，靠这个条件只挑出真正多出旧明细的人）。
WITH l AS (
    SELECT u.id, substr(u.last_traffic_reset_at, 1, 10) AS reset_day,
           COALESCE(u.upload_bytes, 0) + COALESCE(u.download_bytes, 0) AS counter,
           SUM(d.billed_up + d.billed_down) AS all_rows,
           COALESCE(SUM(d.billed_up + d.billed_down) FILTER (WHERE d.date >= substr(u.last_traffic_reset_at, 1, 10)), 0) AS since_reset
    FROM users u JOIN usage_daily d ON d.user_id = u.id
    WHERE COALESCE(u.last_traffic_reset_at, '') <> ''
    GROUP BY u.id
)
DELETE FROM usage_daily d USING l
WHERE d.user_id = l.id AND l.all_rows > l.counter AND l.since_reset >= l.counter AND d.date < l.reset_day;

-- 2. 剩下的差额逐列补齐。
--    账本少了（明细表出现前的用量）：补一行没有节点的历史用量，日期取最早一行或注册日。
--    账本多了（重置当天的行里含重置前的流量）：从最早的行往后扣，同一天先扣最大的。
DO $$
DECLARE
    r record;
    x record;
    col text;
    need bigint;
    taken bigint;
BEGIN
    FOR r IN
        SELECT u.id,
               COALESCE(l.first_day, NULLIF(substr(COALESCE(u.created_at, ''), 1, 10), ''), to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD')) AS day,
               COALESCE(u.upload_bytes, 0) - COALESCE(l.bu, 0) AS d_bu,
               COALESCE(u.download_bytes, 0) - COALESCE(l.bd, 0) AS d_bd,
               COALESCE(u.raw_upload_bytes, 0) - COALESCE(l.ru, 0) AS d_ru,
               COALESCE(u.raw_download_bytes, 0) - COALESCE(l.rd, 0) AS d_rd
        FROM users u
        LEFT JOIN (SELECT user_id, SUM(billed_up)::int8 AS bu, SUM(billed_down)::int8 AS bd, SUM(up_bytes)::int8 AS ru,
                          SUM(down_bytes)::int8 AS rd, MIN(date) AS first_day
                   FROM usage_daily GROUP BY user_id) l ON l.user_id = u.id
    LOOP
        IF r.d_bu > 0 OR r.d_bd > 0 OR r.d_ru > 0 OR r.d_rd > 0 THEN
            INSERT INTO usage_daily (date, node_id, user_id, kind, inbound, billed_up, billed_down, up_bytes, down_bytes)
            VALUES (r.day, '', r.id, 'legacy', '', GREATEST(r.d_bu, 0), GREATEST(r.d_bd, 0), GREATEST(r.d_ru, 0), GREATEST(r.d_rd, 0))
            ON CONFLICT (date, node_id, user_id, kind, inbound) DO UPDATE SET
                billed_up = usage_daily.billed_up + excluded.billed_up, billed_down = usage_daily.billed_down + excluded.billed_down,
                up_bytes = usage_daily.up_bytes + excluded.up_bytes, down_bytes = usage_daily.down_bytes + excluded.down_bytes;
        END IF;
        FOREACH col IN ARRAY ARRAY['billed_up', 'billed_down', 'up_bytes', 'down_bytes'] LOOP
            need := CASE col WHEN 'billed_up' THEN -r.d_bu WHEN 'billed_down' THEN -r.d_bd WHEN 'up_bytes' THEN -r.d_ru ELSE -r.d_rd END;
            CONTINUE WHEN need <= 0;
            FOR x IN EXECUTE format(
                'SELECT date, node_id, kind, inbound, %1$I AS v FROM usage_daily WHERE user_id = $1 AND %1$I > 0
                 ORDER BY date, %1$I DESC, node_id, kind, inbound', col) USING r.id
            LOOP
                EXIT WHEN need <= 0;
                taken := LEAST(x.v, need);
                EXECUTE format('UPDATE usage_daily SET %1$I = %1$I - $1
                                WHERE user_id = $2 AND date = $3 AND node_id = $4 AND kind = $5 AND inbound = $6', col)
                    USING taken, r.id, x.date, x.node_id, x.kind, x.inbound;
                need := need - taken;
            END LOOP;
            IF need > 0 THEN
                RAISE EXCEPTION '用户 % 的账本 % 不够扣，还差 %', r.id, col, need;
            END IF;
        END LOOP;
    END LOOP;
END $$;

-- 3. 核对：每个人账本合计 = 用户表上的累计值，四列都要相等。
DO $$
DECLARE
    bad text;
BEGIN
    SELECT string_agg(u.id, ', ') INTO bad
    FROM users u
    LEFT JOIN (SELECT user_id, SUM(billed_up)::int8 AS bu, SUM(billed_down)::int8 AS bd, SUM(up_bytes)::int8 AS ru, SUM(down_bytes)::int8 AS rd
               FROM usage_daily GROUP BY user_id) l ON l.user_id = u.id
    WHERE (COALESCE(u.upload_bytes, 0), COALESCE(u.download_bytes, 0), COALESCE(u.raw_upload_bytes, 0), COALESCE(u.raw_download_bytes, 0))
          IS DISTINCT FROM (COALESCE(l.bu, 0), COALESCE(l.bd, 0), COALESCE(l.ru, 0), COALESCE(l.rd, 0));
    IF bad IS NOT NULL THEN
        RAISE EXCEPTION '账本和用户累计值对不上: %', bad;
    END IF;
END $$;

COMMENT ON COLUMN users.upload_bytes IS '已停用（迁移 104）：已用流量是 usage_daily 求和';
COMMENT ON COLUMN users.download_bytes IS '已停用（迁移 104）：已用流量是 usage_daily 求和';
COMMENT ON COLUMN users.used_bytes IS '已停用（迁移 104）：已用流量是 usage_daily 求和';
COMMENT ON COLUMN users.raw_upload_bytes IS '已停用（迁移 104）：原始流量是 usage_daily 求和';
COMMENT ON COLUMN users.raw_download_bytes IS '已停用（迁移 104）：原始流量是 usage_daily 求和';
COMMENT ON COLUMN nodes.upload_bytes IS '已停用（迁移 104）：节点流量由节点直接报给 Grafana';
COMMENT ON COLUMN nodes.download_bytes IS '已停用（迁移 104）：节点流量由节点直接报给 Grafana';
