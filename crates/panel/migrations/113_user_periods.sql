-- 已付费、还没开始的期：一份套餐是一期（流量 + 天数），按 id 先后开始，开始时发流量并删掉这一行。
-- users.expire_at 是全部期用完的时间；当期结束时间 = expire_at 减去这里的天数之和。
CREATE TABLE user_periods (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id text NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    traffic_bytes bigint NOT NULL CHECK (traffic_bytes >= 0),
    days bigint NOT NULL CHECK (days > 0)
);
CREATE INDEX user_periods_user ON user_periods (user_id, id);

-- 老用户：以前可以用 30 天有效期换一次流量清零（剩余有效期要超过 30 天），清零后又能用满整个额度。
-- 换成等值的期：以前能清零几次就排几期，每期 30 天、流量等于现在的总额度，谁能用的总量都不变少。
-- 到期时间和剩余流量不变。按周期重置的照旧由周期发流量；长期有效的以前也不能换。
INSERT INTO user_periods (user_id, traffic_bytes, days)
SELECT u.id, u.traffic_limit_bytes, 30
FROM users u
CROSS JOIN LATERAL generate_series(1, ceil(extract(epoch FROM (NULLIF(u.expire_at, '')::timestamptz - now())) / 86400 / 30)::bigint - 1)
WHERE NOT u.is_admin
  AND COALESCE(NULLIF(u.data_limit_reset_strategy, ''), 'no_reset') = 'no_reset'
  AND COALESCE(u.traffic_limit_bytes, 0) > 0;
