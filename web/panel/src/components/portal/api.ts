// 用户自助页接口（crates/panel/src/http/portal.rs）。路径里的订阅令牌就是凭据。
import { request } from "./request"

export type PortalStatus = "active" | "limited" | "expired" | "disabled"

export type Announcement = {
  id: string
  title: string
  /** Markdown */
  content: string
  /** 激活的那条；其余是历史公告 */
  enabled: boolean
  created_at: string
}

export type PortalInfo = {
  username: string
  status: PortalStatus
  sub_url: string
  /** 计费流量（网卡实测 × 线路倍数），本周期 */
  upload_bytes: number
  download_bytes: number
  total_bytes: number
  /** 0 表示不限流量 */
  data_limit: number
  expire_at: string | null
  next_traffic_reset_at: string | null
  auto_traffic_reset: boolean
  announcements?: Announcement[]
  plan_name?: string
}

export type DailyUsage = {
  date: string
  upload_bytes: number
  download_bytes: number
  raw_upload_bytes: number
  raw_download_bytes: number
}

export type NodeUsage = {
  node_id: string
  node_name: string
  /** 计费流量：实际流量乘线路倍率，计入额度 */
  total_bytes: number
  /** 实际流量：服务器网卡实测的上传加下载 */
  measured_bytes: number
}

export type PortalHost = {
  host_id: string
  protocol: string
  country: string
  region: string
  network: string
  entry: string
  remark: string
  node_name: string
  /** 计流量的倍数：实际流量 × 它 = 计入的流量。默认 1 */
  traffic_rate: number
  excluded: boolean
}

export type TicketStatus = "open" | "replied" | "closed"

export type Ticket = {
  id: string
  title: string
  status: TicketStatus
  created_at: string
  updated_at: string
}

export type TicketMessage = {
  id: string
  content: string
  is_admin: boolean
  created_at: string
}

export type TicketImage = {
  id: string
  filename: string
  stored_name: string
}

export function portalApi(token: string) {
  const base = `/v1/portal/${encodeURIComponent(token)}`
  return {
    info: () => request<PortalInfo>(`${base}/info`),
    daily: () => request<{ daily: DailyUsage[] | null }>(`${base}/daily-usage`).then((r) => r.daily ?? []),
    /** 各服务器的用量；给了 date（UTC 日期）就只看那一天。 */
    nodes: (date: string | null) =>
      request<{ usage: NodeUsage[] | null }>(`${base}/node-usage${date ? `?date=${encodeURIComponent(date)}` : ""}`).then((r) => r.usage ?? []),
    hosts: () => request<{ hosts: PortalHost[] | null }>(`${base}/hosts`).then((r) => r.hosts ?? []),
    setExcluded: (host_id: string, excluded: boolean) => request<{ ok: boolean }>(`${base}/hosts/exclude`, { json: { host_id, excluded } }),
    resetTraffic: () => request<{ ok: boolean }>(`${base}/reset-traffic`, { method: "POST" }),
    setAutoReset: (enabled: boolean) => request<{ ok: boolean; reset: boolean }>(`${base}/auto-traffic-reset`, { json: { enabled } }),
    tickets: () => request<{ tickets: Ticket[] | null }>(`${base}/tickets`).then((r) => r.tickets ?? []),
    ticket: (id: string) =>
      request<{ ticket: Ticket; messages: TicketMessage[] | null }>(`${base}/tickets/${encodeURIComponent(id)}`).then((r) => ({
        ticket: r.ticket,
        messages: r.messages ?? [],
      })),
    createTicket: (title: string, content: string) => request<Ticket>(`${base}/tickets`, { json: { title, content } }),
    reply: (id: string, content: string) => request<TicketMessage>(`${base}/tickets/${encodeURIComponent(id)}/reply`, { json: { content } }),
    uploadImage: (id: string, file: File) => {
      const form = new FormData()
      form.append("file", file)
      return request<TicketImage>(`${base}/tickets/${encodeURIComponent(id)}/images`, { form })
    },
    /** 换新的订阅令牌（订阅链接和代理密码一起换），旧链接立即失效。 */
    resetToken: () => request<{ token: string }>(`${base}/reset-token`, { method: "POST" }),
  }
}

export type PortalApi = ReturnType<typeof portalApi>

/** 订阅地址用当前站点拼（不用后端按请求头拼的 sub_url，开发时那是后端的地址）。 */
export function subscriptionUrl(token: string) {
  return `${window.location.origin}/sub/${token}`
}

/** 订阅转换服务（ruleflow），给 Clash、Surge、sing-box 生成专用订阅。换域名或模板只改这里。 */
const CONVERT_BASE_URL = "https://n.181112.xyz/convert"

export const CLIENT_LINKS = [
  { id: "clash", label: "Clash", build: (sub: string) => `${CONVERT_BASE_URL}?template=161573365351168&url=${encodeURIComponent(sub)}` },
  { id: "surge", label: "Surge", build: (sub: string) => `${CONVERT_BASE_URL}?template=161782616067712&target=surge&url=${encodeURIComponent(sub)}` },
  { id: "singbox", label: "sing-box", build: (sub: string) => `${CONVERT_BASE_URL}?template=161268503412384&target=sing-box&url=${encodeURIComponent(sub)}` },
] as const

/** 自助重置流量要扣的有效期天数（后端 TRAFFIC_RESET_COST_DAYS）。 */
export const RESET_COST_DAYS = 30
const DAY = 86_400_000

/** 剩余有效期够不够换一次流量。 */
export function canPayReset(info: PortalInfo, now = Date.now()): boolean {
  return !!info.expire_at && new Date(info.expire_at).getTime() > now + RESET_COST_DAYS * DAY
}

/** 不能自助重置流量的原因（与后端 check_traffic_reset 一致）；可以重置时返回 null。 */
export function resetBlocker(info: PortalInfo, now = Date.now()): string | null {
  if (info.status === "disabled") return "账户已停用，不能自助重置"
  if (info.upload_bytes + info.download_bytes <= 0) return "还没有用过流量，不需要重置"
  if (!info.expire_at) return "长期有效的账户不支持自助重置"
  if (!canPayReset(info, now)) return `剩余有效期不足 ${RESET_COST_DAYS} 天，不能重置`
  return null
}

/** 重置后的到期时间。 */
export function expiryAfterReset(expire: string) {
  return new Date(new Date(expire).getTime() - RESET_COST_DAYS * DAY)
}
