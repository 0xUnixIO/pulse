-- 去掉剩下的历史遗留（2026-12-18，用户："不需要历史遗留"）。
--   * 中转改为指向落地节点（inbounds.relay_to），接收端口由面板自动选，不再借 SS 入站的名义；
--   * 删除不再起作用的列和设置项；SQLite 时代的 0/1 整数改成布尔，主键改成常规名字；
--   * 补上外键：删父记录时子记录跟着删，不会再留下孤立行；
--   * 访问记录：xray 风格的 "入站 >> 出口" 和 "tcp:目标" 拆成结构化的 outcome、network。

-- ── 中转 ──────────────────────────────────────────────────────────────
ALTER TABLE inbounds ADD COLUMN relay_to text;
UPDATE inbounds i SET relay_to = t.node_id FROM inbounds t WHERE i.outbound_id = 'nodeib:' || t.id;
ALTER TABLE inbounds DROP COLUMN outbound_id, DROP COLUMN security, DROP COLUMN extra;
-- AnyTLS 入站走节点的 TLS 入口（按域名分流），自己不监听端口；标签先定下来，端口清零
UPDATE inbounds SET tag = protocol || '-' || port WHERE COALESCE(tag, '') = '';
UPDATE inbounds SET port = 0 WHERE protocol = 'anytls';

-- ── 节点 ──────────────────────────────────────────────────────────────
-- base_url（旧节点 API 地址）+ ip_override 合成一个公网地址
ALTER TABLE nodes ADD COLUMN address text NOT NULL DEFAULT '';
UPDATE nodes SET address = CASE
    WHEN COALESCE(ip_override, '') <> '' THEN ip_override
    ELSE COALESCE(substring(base_url FROM '^[A-Za-z]+://\[?([^]/:]+)'), '')
END;
ALTER TABLE nodes DROP COLUMN base_url, DROP COLUMN ip_override, DROP COLUMN certificate, DROP COLUMN is_landing, DROP COLUMN traffic_rate;
ALTER TABLE nodes ALTER COLUMN disabled DROP DEFAULT;
ALTER TABLE nodes ALTER COLUMN disabled TYPE boolean USING disabled <> 0;
ALTER TABLE nodes ALTER COLUMN disabled SET DEFAULT false;

-- ── 接入地址：只有 AnyTLS 和 SS，xray 的传输参数都用不到 ─────────────────
ALTER TABLE hosts DROP COLUMN host, DROP COLUMN path, DROP COLUMN security, DROP COLUMN alpn, DROP COLUMN fingerprint,
    DROP COLUMN mux_enable, DROP COLUMN relay_node_id, DROP COLUMN https_port;
ALTER TABLE hosts ALTER COLUMN allow_insecure DROP DEFAULT;
ALTER TABLE hosts ALTER COLUMN allow_insecure TYPE boolean USING COALESCE(allow_insecure, 0) <> 0;
ALTER TABLE hosts ALTER COLUMN allow_insecure SET DEFAULT false;
ALTER TABLE hosts ALTER COLUMN allow_insecure SET NOT NULL;

-- ── 用户和授权：凭据只在 users.secret 一处 ───────────────────────────────
ALTER TABLE users DROP COLUMN on_hold_expire_at, DROP COLUMN uuid;
ALTER TABLE user_inbounds DROP COLUMN uuid, DROP COLUMN secret, DROP COLUMN node_id;

-- ── 设置项：已删除功能的、和被按环境区分的键取代的旧单键 ─────────────────
INSERT INTO settings (key, value) SELECT 'stripe_live_secret_key', value FROM settings WHERE key = 'stripe_secret_key' AND value <> ''
ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value WHERE settings.value = '';
INSERT INTO settings (key, value) SELECT 'stripe_live_webhook_secret', value FROM settings WHERE key = 'stripe_webhook_secret' AND value <> ''
ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value WHERE settings.value = '';
DELETE FROM settings WHERE key IN ('stripe_secret_key', 'stripe_webhook_secret', 'alert_bark_url', 'announcement_content',
    'announcement_enabled', 'announcement_title', 'caddy_cf_token', 'github_token', 'ip_sentinel_interval_hours',
    'ip_sentinel_last_run_at', 'log_daily_retain_days', 'log_uptime_retain_days');

-- ── 外键：先清掉已有的孤立行 ──────────────────────────────────────────
DELETE FROM inbounds i WHERE NOT EXISTS (SELECT 1 FROM nodes n WHERE n.id = i.node_id);
UPDATE inbounds i SET relay_to = NULL WHERE relay_to IS NOT NULL AND NOT EXISTS (SELECT 1 FROM nodes n WHERE n.id = i.relay_to);
DELETE FROM hosts h WHERE NOT EXISTS (SELECT 1 FROM inbounds i WHERE i.id = h.inbound_id);
DELETE FROM user_inbounds ui WHERE NOT EXISTS (SELECT 1 FROM users u WHERE u.id = ui.user_id)
    OR NOT EXISTS (SELECT 1 FROM inbounds i WHERE i.id = ui.inbound_id);
DELETE FROM user_host_exclusions e WHERE NOT EXISTS (SELECT 1 FROM users u WHERE u.id = e.user_id)
    OR NOT EXISTS (SELECT 1 FROM hosts h WHERE h.id = e.host_id);
DELETE FROM user_group_members m WHERE NOT EXISTS (SELECT 1 FROM users u WHERE u.id = m.user_id)
    OR NOT EXISTS (SELECT 1 FROM user_groups g WHERE g.id = m.group_id);
DELETE FROM ticket_messages m WHERE NOT EXISTS (SELECT 1 FROM tickets t WHERE t.id = m.ticket_id);
DELETE FROM ticket_images m WHERE NOT EXISTS (SELECT 1 FROM tickets t WHERE t.id = m.ticket_id);
DELETE FROM sub_access_logs s WHERE NOT EXISTS (SELECT 1 FROM users u WHERE u.id = s.user_id);
DELETE FROM enroll_tokens t WHERE NOT EXISTS (SELECT 1 FROM nodes n WHERE n.id = t.node_id);
DELETE FROM node_config_state s WHERE NOT EXISTS (SELECT 1 FROM nodes n WHERE n.id = s.node_id);
DELETE FROM node_link_peers s WHERE NOT EXISTS (SELECT 1 FROM nodes n WHERE n.id = s.node_id);
DELETE FROM node_usage_cursor s WHERE NOT EXISTS (SELECT 1 FROM nodes n WHERE n.id = s.node_id);

ALTER TABLE inbounds ALTER COLUMN node_id SET NOT NULL;
ALTER TABLE hosts ALTER COLUMN inbound_id SET NOT NULL;
ALTER TABLE user_inbounds ALTER COLUMN user_id SET NOT NULL;
ALTER TABLE user_inbounds ALTER COLUMN inbound_id SET NOT NULL;
ALTER TABLE user_inbounds ALTER COLUMN inbound_id DROP DEFAULT;

ALTER TABLE inbounds ADD FOREIGN KEY (node_id) REFERENCES nodes (id) ON DELETE CASCADE DEFERRABLE;
-- 外键都可延迟检查：备份还原时先清空、再按任意顺序导入，提交时统一检查。
-- 还有中转指向的落地节点不能删（面板先检查并给出原因）
ALTER TABLE inbounds ADD FOREIGN KEY (relay_to) REFERENCES nodes (id) DEFERRABLE;
ALTER TABLE hosts ADD FOREIGN KEY (inbound_id) REFERENCES inbounds (id) ON DELETE CASCADE DEFERRABLE;
ALTER TABLE user_inbounds ADD FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE DEFERRABLE;
ALTER TABLE user_inbounds ADD FOREIGN KEY (inbound_id) REFERENCES inbounds (id) ON DELETE CASCADE DEFERRABLE;
ALTER TABLE user_host_exclusions ADD FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE DEFERRABLE;
ALTER TABLE user_host_exclusions ADD FOREIGN KEY (host_id) REFERENCES hosts (id) ON DELETE CASCADE DEFERRABLE;
ALTER TABLE user_group_members ADD FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE DEFERRABLE;
ALTER TABLE user_group_members ADD FOREIGN KEY (group_id) REFERENCES user_groups (id) ON DELETE CASCADE DEFERRABLE;
ALTER TABLE ticket_messages ADD FOREIGN KEY (ticket_id) REFERENCES tickets (id) ON DELETE CASCADE DEFERRABLE;
ALTER TABLE ticket_images ADD FOREIGN KEY (ticket_id) REFERENCES tickets (id) ON DELETE CASCADE DEFERRABLE;
ALTER TABLE sub_access_logs ADD FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE DEFERRABLE;
ALTER TABLE enroll_tokens ADD FOREIGN KEY (node_id) REFERENCES nodes (id) ON DELETE CASCADE DEFERRABLE;
ALTER TABLE node_config_state ADD FOREIGN KEY (node_id) REFERENCES nodes (id) ON DELETE CASCADE DEFERRABLE;
ALTER TABLE node_link_peers ADD FOREIGN KEY (node_id) REFERENCES nodes (id) ON DELETE CASCADE DEFERRABLE;
ALTER TABLE node_usage_cursor ADD FOREIGN KEY (node_id) REFERENCES nodes (id) ON DELETE CASCADE DEFERRABLE;
-- 账本跟着用户删；节点删了账本保留：已用流量按账本算，删了等于把用户用掉的流量还回去
DELETE FROM usage_daily d WHERE NOT EXISTS (SELECT 1 FROM users u WHERE u.id = d.user_id);
ALTER TABLE usage_daily ADD FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE DEFERRABLE;
DELETE FROM portal_sessions s WHERE NOT EXISTS (SELECT 1 FROM users u WHERE u.id = s.user_id);
ALTER TABLE portal_sessions ADD FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE DEFERRABLE;
-- 节点域名：没匹配到节点为 NULL（原来是空串）
ALTER TABLE node_domains ALTER COLUMN node_id DROP NOT NULL, ALTER COLUMN node_id DROP DEFAULT;
UPDATE node_domains d SET node_id = NULL WHERE node_id = '' OR NOT EXISTS (SELECT 1 FROM nodes n WHERE n.id = d.node_id);
ALTER TABLE node_domains ADD FOREIGN KEY (node_id) REFERENCES nodes (id) ON DELETE SET NULL DEFERRABLE;
CREATE INDEX IF NOT EXISTS idx_inbounds_relay_to ON inbounds (relay_to) WHERE relay_to IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_user_host_exclusions_host ON user_host_exclusions (host_id);
CREATE INDEX IF NOT EXISTS idx_user_group_members_user ON user_group_members (user_id);

-- ── SQLite 时代的主键名 ───────────────────────────────────────────────
DO $$
DECLARE r record;
BEGIN
    FOR r IN SELECT conrelid::regclass::text AS t, conname FROM pg_constraint
             WHERE connamespace = 'public'::regnamespace AND contype = 'p' AND conname LIKE '%sqlite%' LOOP
        EXECUTE format('ALTER TABLE %I RENAME CONSTRAINT %I TO %I', r.t, r.conname, r.t || '_pkey');
    END LOOP;
END $$;

-- ── 访问记录 ──────────────────────────────────────────────────────────
ALTER TABLE access_logs ADD COLUMN outcome text NOT NULL DEFAULT '', ADD COLUMN network text NOT NULL DEFAULT '';
UPDATE access_logs SET
    outcome = split_part(route_tag, ' >> ', 2),
    network = CASE WHEN destination ~ '^(tcp|udp):' THEN left(destination, 3) ELSE '' END,
    destination = CASE WHEN destination ~ '^(tcp|udp):' THEN substr(destination, 5) ELSE destination END;
ALTER TABLE access_logs DROP COLUMN route_tag;
