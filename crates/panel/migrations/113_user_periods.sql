-- 已付费、还没开始的期：一份套餐是一期（流量 + 天数），按 id 先后开始，开始时发流量并删掉这一行。
-- users.expire_at 是全部期用完的时间；当期结束时间 = expire_at 减去这里的天数之和。
CREATE TABLE user_periods (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id text NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    traffic_bytes bigint NOT NULL CHECK (traffic_bytes >= 0),
    days bigint NOT NULL CHECK (days > 0)
);
CREATE INDEX user_periods_user ON user_periods (user_id, id);

-- 老用户：以前剩余天数可以换流量，现在换成排队的期。剩余有效期每满一期的天数算一期，
-- 减去手里剩余流量已经抵得上的期数（多买、续费时流量是一次发完的）。到期时间和剩余流量都不变。
-- 只处理有套餐、不按周期重置的用户；按周期重置的照旧由周期发流量。
INSERT INTO user_periods (user_id, traffic_bytes, days)
SELECT u.id, p.traffic_limit, p.duration_days
FROM users u
JOIN plans p ON p.id = u.current_plan_id AND p.traffic_limit > 0 AND p.duration_days > 0
CROSS JOIN LATERAL (
    SELECT floor(extract(epoch FROM (NULLIF(u.expire_at, '')::timestamptz - now())) / 86400 / p.duration_days)::bigint AS by_days,
           GREATEST(COALESCE(u.traffic_limit_bytes, 0)
               - (SELECT COALESCE(SUM(d.billed_up + d.billed_down), 0) FROM usage_daily d WHERE d.user_id = u.id), 0)::bigint / p.traffic_limit AS in_hand
) x
CROSS JOIN LATERAL generate_series(1, x.by_days - x.in_hand)
WHERE NOT u.is_admin
  AND COALESCE(NULLIF(u.data_limit_reset_strategy, ''), 'no_reset') = 'no_reset'
  AND COALESCE(u.traffic_limit_bytes, 0) > 0;
