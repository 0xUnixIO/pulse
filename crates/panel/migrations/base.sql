-- 基础表结构：线上库（Go 面板迁移到第 7 版）导出，去掉了已删除功能的表和从 SQLite 迁移时留下的重复索引。
-- 只用于新建的空库（本地测试、新部署）；线上库已有这些表，不会再执行。

CREATE TABLE access_logs (
    id bigint NOT NULL,
    node_id text NOT NULL,
    username text NOT NULL,
    source_ip text NOT NULL,
    destination text NOT NULL,
    route_tag text DEFAULT ''::text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    source_port text DEFAULT ''::text NOT NULL,
    remote_ip text DEFAULT ''::text NOT NULL,
    protocol text DEFAULT ''::text NOT NULL,
    inbound_tag text DEFAULT ''::text NOT NULL
);

CREATE SEQUENCE access_logs_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE access_logs_id_seq OWNED BY access_logs.id;

CREATE TABLE announcements (
    id text NOT NULL,
    title text DEFAULT ''::text,
    content text DEFAULT ''::text,
    enabled boolean DEFAULT false,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE cf_domains (
    id text NOT NULL,
    cf_token text,
    zone_id text,
    zone_name text,
    remark text DEFAULT ''::text
);

CREATE TABLE enroll_tokens (
    token text NOT NULL,
    node_id text NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    consumed_at timestamp with time zone,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE hosts (
    id text NOT NULL,
    inbound_id text,
    remark text DEFAULT ''::text,
    address text DEFAULT ''::text,
    port bigint DEFAULT '0'::bigint,
    sni text DEFAULT ''::text,
    host text DEFAULT ''::text,
    path text DEFAULT ''::text,
    security text DEFAULT 'none'::text,
    alpn text DEFAULT ''::text,
    fingerprint text DEFAULT ''::text,
    allow_insecure bigint DEFAULT '0'::bigint,
    mux_enable bigint DEFAULT '0'::bigint,
    reality_public_key text DEFAULT ''::text,
    reality_short_id text DEFAULT ''::text,
    reality_spider_x text DEFAULT ''::text,
    country text DEFAULT ''::text,
    region text DEFAULT ''::text,
    network text DEFAULT ''::text,
    entry text DEFAULT ''::text,
    tags text DEFAULT ''::text,
    relay_node_id text DEFAULT ''::text NOT NULL,
    https_port integer DEFAULT 0 NOT NULL
);

CREATE TABLE inbounds (
    id text NOT NULL,
    node_id text,
    protocol text,
    tag text,
    port bigint,
    method text DEFAULT ''::text,
    password text DEFAULT ''::text,
    security text DEFAULT ''::text,
    reality_private_key text DEFAULT ''::text,
    reality_public_key text DEFAULT ''::text,
    reality_handshake_addr text DEFAULT ''::text,
    reality_short_id text DEFAULT ''::text,
    tls_cert_path text DEFAULT ''::text,
    tls_key_path text DEFAULT ''::text,
    outbound_id text DEFAULT ''::text,
    traffic_rate double precision DEFAULT '1'::real,
    extra text DEFAULT ''::text NOT NULL
);

CREATE TABLE node_daily_usage (
    node_id text NOT NULL,
    date text NOT NULL,
    upload_bytes bigint DEFAULT '0'::bigint,
    download_bytes bigint DEFAULT '0'::bigint
);

CREATE TABLE node_domains (
    id text NOT NULL,
    node_id text DEFAULT ''::text NOT NULL,
    cf_domain_id text NOT NULL,
    fqdn text NOT NULL,
    record_type text DEFAULT 'A'::text NOT NULL,
    content text DEFAULT ''::text NOT NULL,
    proxied boolean DEFAULT false NOT NULL,
    synced_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE nodes (
    id text NOT NULL,
    name text,
    base_url text,
    certificate text DEFAULT ''::text,
    upload_bytes bigint DEFAULT '0'::bigint,
    download_bytes bigint DEFAULT '0'::bigint,
    traffic_rate real DEFAULT '1'::real,
    expire_at text,
    panel_url text DEFAULT ''::text,
    remark text DEFAULT ''::text,
    ip_override text DEFAULT ''::text,
    disabled integer DEFAULT 0 NOT NULL,
    tls_mode text DEFAULT ''::text NOT NULL,
    is_landing boolean DEFAULT true NOT NULL,
    https_port integer DEFAULT 0 NOT NULL,
    acme_email text DEFAULT ''::text NOT NULL,
    panel_domain text DEFAULT ''::text NOT NULL,
    extra_proxies text DEFAULT ''::text NOT NULL
);

CREATE TABLE orders (
    id text NOT NULL,
    user_id text DEFAULT ''::text,
    plan_id text DEFAULT ''::text,
    email text DEFAULT ''::text,
    stripe_session_id text DEFAULT ''::text,
    stripe_subscription_id text DEFAULT ''::text,
    stripe_customer_id text DEFAULT ''::text,
    status text DEFAULT 'pending'::text,
    amount_cents bigint DEFAULT '0'::bigint,
    currency text DEFAULT 'usd'::text,
    created_at text,
    paid_at text,
    last_invoice_id text DEFAULT ''::text,
    quantity integer DEFAULT 1 NOT NULL
);

CREATE TABLE plans (
    id text NOT NULL,
    name text DEFAULT ''::text,
    description text DEFAULT ''::text,
    type text DEFAULT 'one_time'::text,
    price_cents bigint DEFAULT '0'::bigint,
    currency text DEFAULT 'usd'::text,
    stripe_price_id text DEFAULT ''::text,
    traffic_limit bigint DEFAULT '0'::bigint,
    duration_days bigint DEFAULT '0'::bigint,
    data_limit_reset_strategy text DEFAULT 'no_reset'::text,
    inbound_ids text DEFAULT ''::text,
    sort_order bigint DEFAULT '0'::bigint,
    enabled bigint DEFAULT '0'::bigint,
    created_at text,
    stock_limit bigint DEFAULT '-1'::bigint,
    stock_sold bigint DEFAULT '0'::bigint,
    mode text DEFAULT 'live'::text,
    user_group_ids text DEFAULT ''::text NOT NULL
);

CREATE TABLE portal_sessions (
    token text NOT NULL,
    user_id text NOT NULL,
    expires_at timestamp with time zone NOT NULL
);

CREATE TABLE sessions (
    token text NOT NULL,
    username text,
    created_at text
);

CREATE TABLE settings (
    key text NOT NULL,
    value text DEFAULT ''::text
);

CREATE TABLE sub_access_logs (
    id bigint NOT NULL,
    user_id text,
    ip text DEFAULT ''::text,
    user_agent text DEFAULT ''::text,
    accessed_at text
);

CREATE SEQUENCE sub_access_logs_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE sub_access_logs_id_seq OWNED BY sub_access_logs.id;

CREATE TABLE ticket_images (
    id text NOT NULL,
    ticket_id text,
    filename text DEFAULT ''::text,
    stored_name text DEFAULT ''::text,
    size bigint DEFAULT '0'::bigint,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE ticket_messages (
    id text NOT NULL,
    ticket_id text,
    content text DEFAULT ''::text,
    is_admin boolean DEFAULT false,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE tickets (
    id text NOT NULL,
    user_id text,
    username text DEFAULT ''::text,
    title text DEFAULT ''::text,
    status text DEFAULT 'open'::text,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE user_group_members (
    group_id text NOT NULL,
    user_id text NOT NULL
);

CREATE TABLE user_groups (
    id text NOT NULL,
    name text DEFAULT ''::text NOT NULL,
    remark text DEFAULT ''::text NOT NULL,
    inbound_ids text DEFAULT ''::text NOT NULL
);

CREATE TABLE user_host_exclusions (
    user_id text NOT NULL,
    host_id text NOT NULL
);

CREATE TABLE user_inbounds (
    id text NOT NULL,
    user_id text,
    inbound_id text DEFAULT ''::text,
    node_id text DEFAULT ''::text,
    uuid text DEFAULT ''::text,
    secret text DEFAULT ''::text,
    synced_upload_bytes bigint DEFAULT '0'::bigint,
    synced_download_bytes bigint DEFAULT '0'::bigint,
    created_at text,
    group_id text DEFAULT ''::text NOT NULL
);

CREATE TABLE user_node_daily_usage (
    user_id text NOT NULL,
    node_id text NOT NULL,
    date text NOT NULL,
    upload_bytes bigint DEFAULT '0'::bigint,
    download_bytes bigint DEFAULT '0'::bigint,
    raw_upload_bytes bigint DEFAULT 0 NOT NULL,
    raw_download_bytes bigint DEFAULT 0 NOT NULL
);

CREATE TABLE users (
    id text NOT NULL,
    username text,
    status text DEFAULT 'active'::text,
    note text DEFAULT ''::text,
    expire_at text,
    data_limit_reset_strategy text DEFAULT 'no_reset'::text,
    traffic_limit_bytes bigint DEFAULT '0'::bigint,
    upload_bytes bigint DEFAULT '0'::bigint,
    download_bytes bigint DEFAULT '0'::bigint,
    used_bytes bigint DEFAULT '0'::bigint,
    on_hold_expire_at text,
    last_traffic_reset_at text,
    online_at text,
    connections bigint DEFAULT '0'::bigint,
    devices bigint DEFAULT '0'::bigint,
    created_at text,
    sub_token text DEFAULT ''::text,
    raw_upload_bytes bigint DEFAULT '0'::bigint,
    raw_download_bytes bigint DEFAULT '0'::bigint,
    current_plan_id text DEFAULT ''::text,
    email text DEFAULT ''::text,
    stripe_customer_id text DEFAULT ''::text,
    uuid text DEFAULT ''::text NOT NULL,
    secret text DEFAULT ''::text NOT NULL,
    password text DEFAULT ''::text NOT NULL,
    is_admin boolean DEFAULT false NOT NULL,
    plan_traffic_limit_bytes bigint DEFAULT 0 NOT NULL,
    auto_traffic_reset boolean DEFAULT false NOT NULL
);

ALTER TABLE ONLY access_logs ALTER COLUMN id SET DEFAULT nextval('access_logs_id_seq'::regclass);

ALTER TABLE ONLY sub_access_logs ALTER COLUMN id SET DEFAULT nextval('sub_access_logs_id_seq'::regclass);

ALTER TABLE ONLY access_logs
    ADD CONSTRAINT access_logs_pkey PRIMARY KEY (id);

ALTER TABLE ONLY enroll_tokens
    ADD CONSTRAINT enroll_tokens_pkey PRIMARY KEY (token);

ALTER TABLE ONLY inbounds
    ADD CONSTRAINT idx_19655_sqlite_autoindex_inbounds_1 PRIMARY KEY (id);

ALTER TABLE ONLY hosts
    ADD CONSTRAINT idx_19671_sqlite_autoindex_hosts_1 PRIMARY KEY (id);

ALTER TABLE ONLY nodes
    ADD CONSTRAINT idx_19695_sqlite_autoindex_nodes_1 PRIMARY KEY (id);

ALTER TABLE ONLY users
    ADD CONSTRAINT idx_19728_sqlite_autoindex_users_1 PRIMARY KEY (id);

ALTER TABLE ONLY user_inbounds
    ADD CONSTRAINT idx_19748_sqlite_autoindex_user_inbounds_1 PRIMARY KEY (id);

ALTER TABLE ONLY sessions
    ADD CONSTRAINT idx_19759_sqlite_autoindex_sessions_1 PRIMARY KEY (token);

ALTER TABLE ONLY settings
    ADD CONSTRAINT idx_19764_sqlite_autoindex_settings_1 PRIMARY KEY (key);

ALTER TABLE ONLY node_daily_usage
    ADD CONSTRAINT idx_19770_sqlite_autoindex_node_daily_usage_1 PRIMARY KEY (node_id, date);

ALTER TABLE ONLY sub_access_logs
    ADD CONSTRAINT idx_19778_sub_access_logs_pkey PRIMARY KEY (id);

ALTER TABLE ONLY user_node_daily_usage
    ADD CONSTRAINT idx_19786_sqlite_autoindex_user_node_daily_usage_1 PRIMARY KEY (user_id, node_id, date);

ALTER TABLE ONLY plans
    ADD CONSTRAINT idx_19815_sqlite_autoindex_plans_1 PRIMARY KEY (id);

ALTER TABLE ONLY orders
    ADD CONSTRAINT idx_19835_sqlite_autoindex_orders_1 PRIMARY KEY (id);

ALTER TABLE ONLY announcements
    ADD CONSTRAINT idx_19876_sqlite_autoindex_announcements_1 PRIMARY KEY (id);

ALTER TABLE ONLY cf_domains
    ADD CONSTRAINT idx_19886_sqlite_autoindex_cf_domains_1 PRIMARY KEY (id);

ALTER TABLE ONLY tickets
    ADD CONSTRAINT idx_19892_sqlite_autoindex_tickets_1 PRIMARY KEY (id);

ALTER TABLE ONLY ticket_messages
    ADD CONSTRAINT idx_19902_sqlite_autoindex_ticket_messages_1 PRIMARY KEY (id);

ALTER TABLE ONLY ticket_images
    ADD CONSTRAINT idx_19910_sqlite_autoindex_ticket_images_1 PRIMARY KEY (id);

ALTER TABLE ONLY node_domains
    ADD CONSTRAINT node_domains_pkey PRIMARY KEY (id);

ALTER TABLE ONLY portal_sessions
    ADD CONSTRAINT portal_sessions_pkey PRIMARY KEY (token);

ALTER TABLE ONLY user_group_members
    ADD CONSTRAINT user_group_members_pkey PRIMARY KEY (group_id, user_id);

ALTER TABLE ONLY user_groups
    ADD CONSTRAINT user_groups_pkey PRIMARY KEY (id);

ALTER TABLE ONLY user_host_exclusions
    ADD CONSTRAINT user_host_exclusions_pkey PRIMARY KEY (user_id, host_id);

CREATE INDEX idx_access_logs_created_at ON access_logs USING btree (created_at DESC);

CREATE INDEX idx_access_logs_node_id ON access_logs USING btree (node_id);

CREATE INDEX idx_access_logs_username ON access_logs USING btree (username);

CREATE INDEX idx_enroll_tokens_expires ON enroll_tokens USING btree (expires_at);

CREATE INDEX idx_hosts_inbound_id ON hosts USING btree (inbound_id);

CREATE INDEX idx_inbounds_node_id ON inbounds USING btree (node_id);

CREATE UNIQUE INDEX idx_node_domains_fqdn ON node_domains USING btree (fqdn);

CREATE INDEX idx_orders_email ON orders USING btree (email);

CREATE INDEX idx_orders_stripe_session_id ON orders USING btree (stripe_session_id);

CREATE INDEX idx_orders_stripe_subscription_id ON orders USING btree (stripe_subscription_id);

CREATE INDEX idx_orders_user_id ON orders USING btree (user_id);

CREATE INDEX idx_sub_access_logs_user_id ON sub_access_logs USING btree (user_id);

CREATE INDEX idx_user_group_members_user ON user_group_members USING btree (user_id);

CREATE INDEX idx_user_host_exclusions_user ON user_host_exclusions USING btree (user_id);

CREATE INDEX idx_user_inbounds_group ON user_inbounds USING btree (group_id) WHERE (group_id <> ''::text);

CREATE INDEX idx_user_inbounds_inbound_id ON user_inbounds USING btree (inbound_id);

CREATE INDEX idx_user_inbounds_node_id ON user_inbounds USING btree (node_id);

CREATE INDEX idx_user_inbounds_user_id ON user_inbounds USING btree (user_id);

CREATE INDEX idx_user_node_daily_usage_date_node ON user_node_daily_usage USING btree (date, node_id);

CREATE UNIQUE INDEX idx_users_sub_token ON users USING btree (sub_token) WHERE (sub_token <> ''::text);

CREATE UNIQUE INDEX idx_users_username ON users USING btree (username);

CREATE UNIQUE INDEX users_one_admin ON users USING btree (is_admin) WHERE (is_admin = true);
