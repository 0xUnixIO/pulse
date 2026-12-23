// Dashboard API response types — GET /v1/stats
// 流量图表已迁到 Grafana，这里只剩计数类摘要

export interface Summary {
  nodes_count: number;
  users_count: number;
  online_users_count: number;
  active_users_count: number;
  disabled_users_count: number;
  expired_users_count: number;
  limited_users_count: number;
  expiring_users_count: number;
  total_connections: number;
  total_devices: number;
  open_tickets_count: number;
  /** Grafana 流量看板地址，未配置时为空串 */
  grafana_url: string;
}

// ── User types ───────────────────────────────────────────────────

export type UserStatus = "active" | "disabled" | "limited" | "expired";
export type ResetStrategy = "no_reset" | "day" | "week" | "month" | "year";

export interface User {
  id: string;
  username: string;
  status: UserStatus;
  effective_status?: UserStatus;
  note: string;
  expire_at?: string;
  data_limit_reset_strategy: ResetStrategy;
  traffic_limit_bytes: number;
  plan_traffic_limit_bytes: number;
  upload_bytes: number;
  download_bytes: number;
  used_bytes: number;
  raw_upload_bytes: number;
  raw_download_bytes: number;
  last_traffic_reset_at?: string;
  online_at?: string;
  connections: number;
  devices: number;
  created_at: string;
  sub_token?: string;
  email?: string;
  secret?: string;
  auto_traffic_reset?: boolean;
  /** 管理员账号也在用户表里，列表要排除它 */
  is_admin?: boolean;
}

export interface UsersResponse {
  users: User[];
  total: number;
}

export interface CreateUserRequest {
  username: string;
  traffic_limit_bytes?: number;
  expire_at?: string;
  data_limit_reset_strategy?: ResetStrategy;
}

export interface UpdateUserRequest {
  status?: UserStatus;
  expire_at?: string;
  data_limit_reset_strategy?: ResetStrategy;
  traffic_limit_bytes?: number;
  note?: string;
}

// ── Node types ───────────────────────────────────────────────────

export interface Node {
  id: string;
  name: string;
  /** 订阅和中转用的公网地址（域名或 IP） */
  address: string;
  acme_email: string;
  panel_domain: string;
  extra_proxies: string;
  expire_at: string | null;
  panel_url: string;
  /** 机器价格，单位为分；null 表示没填 */
  price_cents: number | null;
  /** ISO 4217 币种，如 USD、EUR、CNY */
  price_currency: string;
  /** 每次付款覆盖的月数：1 月付，12 年付 */
  price_period_months: number;
  remark: string;
  /** TLS 入口端口：AnyTLS 和面板域名都从这里进；0 表示默认 443 */
  https_port: number;
  disabled: boolean;
  online?: boolean;
}

export interface NodesResponse {
  nodes: Node[];
}

// ── Inbound types ────────────────────────────────────────────────

export type InboundProtocol = "anytls" | "nyx" | "shadowsocks" | "tsubasa";

export interface Inbound {
  id: string;
  node_id: string;
  protocol: InboundProtocol;
  tag: string;
  /** Shadowsocks 的端口；AnyTLS 走节点 TLS 入口，为 0 */
  port: number;
  /** 中转的落地节点 id；null = 直连 */
  relay_to?: string | null;
  // 以下字段为空时后端不输出
  method?: string;      // Shadowsocks 加密方式
  password?: string;    // Shadowsocks 2022 服务端密钥
  traffic_rate: number;
  /** 每个用户在这条线路上的限速（上下行各自），Mbps；null 不限。中转线路由落地执行 */
  user_speed_mbps?: number | null;
  /** 每个用户在这条线路上的高速额度，MiB（上下行合计）；用完后限为 user_burst_mbps，不用时按它回补。两个都 null 表示不启用 */
  user_burst_mb?: number | null;
  user_burst_mbps?: number | null;
  /** 外部端口转发（如 zf）的出口网段；从这里来的连接带 PROXY 头说明用户真实 IP。只用于 Shadowsocks */
  forwarders?: string[];
  site?: string;
}

export interface InboundsResponse {
  inbounds: Inbound[];
  user_counts?: Record<string, number>;
}

export interface CreateInboundRequest {
  node_id: string;
  protocol: InboundProtocol;
  tag?: string;
  port: number;
  relay_to?: string | null;
  method?: string;
  password?: string;
  traffic_rate?: number;
  user_speed_mbps?: number | null;
  user_burst_mb?: number | null;
  user_burst_mbps?: number | null;
}

// ── Relay target types ───────────────────────────────────────────

/** GET /v1/inbounds/relay-targets：可作中转落地的节点（有 Shadowsocks 入站接收中转） */
export interface RelayTarget {
  id: string;
  name: string;
}

export interface RelayTargetsResponse {
  nodes: RelayTarget[];
}

// ── Host types ───────────────────────────────────────────────────

export interface Host {
  id: string;
  inbound_id: string;
  remark: string;
  address: string;
  port: number;
  sni: string;
  allow_insecure: boolean;
  country?: string;      // 国旗 emoji，如 🇭🇰
  region?: string;       // 地区，如 香港
  network?: string;      // 线路，如 IEPL
  entry?: string;        // 入口城市，如 深圳
  tags?: string;         // 业务标签，如 NF·GPT
}

export interface HostsResponse {
  hosts: Host[];
}

// ── Plan types ───────────────────────────────────────────────

export type PlanType = "subscription" | "one_time";

export interface Plan {
  id: string;
  name: string;
  description: string;
  type: PlanType;
  price_cents: number;
  currency: string;
  stripe_price_id: string;
  traffic_limit: number;
  duration_days: number;
  data_limit_reset_strategy: ResetStrategy;
  user_group_ids: string;
  sort_order: number;
  enabled: boolean;
  mode: "live" | "test";
  stock_limit: number; // -1 = 无限制
  stock_sold: number;
  created_at: string;
}

export interface PlansResponse {
  plans: Plan[];
}

// ── Sub Access Log types ─────────────────────────────────────────

export interface SubAccessLog {
  id: number;
  user_id: string;
  ip: string;
  user_agent: string;
  accessed_at: string;
}

export interface SubAccessLogsResponse {
  logs: SubAccessLog[];
}

// ── CF Domain types ─────────────────────────────────────────────

export interface CFDomain {
  id: string;
  cf_token: string;      // 脱敏显示，如 "sk-***abc"
  zone_id: string;
  zone_name: string;     // example.com
  remark: string;
}

export interface CFDomainsResponse {
  domains: CFDomain[];
}

export interface CFZone {
  id: string;
  name: string;          // example.com
  status: string;        // active, pending
}

export interface CFDNSRecord {
  id: string;
  type: string;          // A, AAAA, CNAME
  name: string;          // sub.example.com
  content: string;       // IP 或目标
  ttl: number;           // 1 = auto
  proxied: boolean;      // CF 代理
  comment?: string;      // CF 控制台备注
}

// ── Node Domain types ────────────────────────────────────────────

export interface NodeDomain {
  id: string;
  node_id: string;       // 为空表示未分配节点
  cf_domain_id: string;
  fqdn: string;          // 完整域名，如 jp.example.com
  record_type: string;   // A、AAAA、CNAME
  content: string;       // IP 或 CNAME 目标
  proxied: boolean;
  synced_at: string;
}

export interface NodeDomainsResponse {
  node_domains: NodeDomain[];
}

// ── UserGroup types ──────────────────────────────────────────────

export interface UserGroup {
  id: string;
  name: string;
  remark: string;
  inbound_ids: string; // 逗号分隔
  member_count?: number;
  member_ids?: string[];
}

export interface UserGroupsResponse { user_groups: UserGroup[] }
export interface UserGroupMember { user_id: string; username: string }
export interface UserGroupMembersResponse { members: UserGroupMember[] }
