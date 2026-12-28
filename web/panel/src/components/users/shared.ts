import { addMonths, addYears } from "date-fns"

import type { Tone } from "@/components/status-badge"
import { daysUntil, GiB } from "@/lib/format"

// 类型以后端为准：crates/panel/src/model/user.rs、crates/panel/src/http/users.rs

export type UserStatus = "active" | "disabled" | "limited" | "expired"

/** 后端的 User，列表、详情、新建、修改接口都带算好的 effective_status。 */
export type PanelUser = {
  id: string
  username: string
  /** 库里只存 active / disabled，到期和超额是算出来的。 */
  status: string
  /** 实际状态：停用 > 到期 > 超额 > 正常，后端算好。 */
  effective_status: UserStatus
  note?: string
  /** 空为永久。 */
  expire_at?: string
  data_limit_reset_strategy: string
  /** 当前额度，0 为不限；上一期没用完的会加在套餐基础额度上。 */
  traffic_limit_bytes: number
  /** 套餐基础额度：按周期重置时额度恢复成它。 */
  plan_traffic_limit_bytes: number
  upload_bytes: number
  download_bytes: number
  /** 本周期计费流量（网卡实测上传+下载 × 线路倍率）。 */
  used_bytes: number
  last_traffic_reset_at?: string
  online_at?: string
  connections: number
  devices: number
  created_at: string
  sub_token?: string
  current_plan_id?: string
  email?: string
  secret?: string
  is_admin: boolean
  /** 流量用完自动开始下一期。 */
  auto_traffic_reset: boolean
  /** 已付费、还没开始的期：期数、天数之和、流量之和。 */
  queued_periods: number
  queued_days: number
  queued_bytes: number
}

export type UsersResponse = { total: number; users: PanelUser[] }

/** 一条线路授权；group_id 非空表示来自用户组。同一线路可能有多条（单独 + 各组）。 */
export type UserGrant = { id: string; user_id: string; inbound_id: string; group_id: string; created_at: string }

export type NodeUsage = { node_id: string; node_name: string; upload_bytes: number; download_bytes: number; total_bytes: number }

export type SubLog = { id: number; ip: string; user_agent: string; accessed_at: string }

export const STATUS_META: Record<UserStatus, { label: string; tone: Tone }> = {
  active: { label: "正常", tone: "success" },
  limited: { label: "超额", tone: "warning" },
  expired: { label: "已过期", tone: "destructive" },
  disabled: { label: "已停用", tone: "muted" },
}

/** 正常使用中、7 天内到期。 */
export function expiringSoon(u: PanelUser) {
  const d = daysUntil(u.expire_at)
  return u.effective_status === "active" && d != null && d >= 0 && d <= 7
}

export type StatusFilter = "all" | "active" | "expiring" | "expired" | "limited" | "disabled"

export const STATUS_FILTERS: { value: StatusFilter; label: string }[] = [
  { value: "all", label: "全部状态" },
  { value: "active", label: "正常" },
  { value: "expiring", label: "即将到期" },
  { value: "expired", label: "已过期" },
  { value: "limited", label: "超额" },
  { value: "disabled", label: "已停用" },
]

export function matchStatus(u: PanelUser, f: StatusFilter) {
  if (f === "all") return true
  if (f === "expiring") return expiringSoon(u)
  return u.effective_status === f
}

export const RESET_OPTIONS = [
  { value: "no_reset", label: "不重置" },
  { value: "day", label: "每天" },
  { value: "week", label: "每周" },
  { value: "month", label: "每月" },
  { value: "year", label: "每年" },
]

export function resetLabel(s: string) {
  return RESET_OPTIONS.find((o) => o.value === s)?.label ?? s
}

/** 下一次按周期重置的时间：从上次重置（没有则从注册）起算一个周期。与后端 next_traffic_reset_at 相同。 */
export function nextResetAt(strategy: string, lastReset: string | null | undefined, createdAt: string): Date | null {
  const base = new Date(lastReset || createdAt)
  if (Number.isNaN(base.getTime())) return null
  switch (strategy) {
    case "day":
      return new Date(base.getTime() + 86_400_000)
    case "week":
      return new Date(base.getTime() + 7 * 86_400_000)
    case "month":
      return addMonths(base, 1)
    case "year":
      return addYears(base, 1)
    default:
      return null
  }
}

/** 用量占额度的比例给出的色调：80% 起提醒，用满为超额。 */
export function usageTone(used: number, limit: number): "default" | "warning" | "destructive" {
  if (limit <= 0) return "default"
  const r = used / limit
  return r >= 1 ? "destructive" : r >= 0.8 ? "warning" : "default"
}

/** 节点 3 分钟内报过这个用户的流量就算在线（与后端统计一致）。 */
export function isOnline(u: PanelUser) {
  return !!u.online_at && Date.now() - Date.parse(u.online_at) < 180_000
}

export const subUrl = (token: string) => `${window.location.origin}/sub/${token}`
export const portalUrl = (token: string) => `${window.location.origin}/user/${token}`

/** 字节 → 输入框里的 GB 文字；0 显示为空（不限）。 */
export function bytesToGbText(bytes: number) {
  return bytes > 0 ? String(parseFloat((bytes / GiB).toFixed(2))) : ""
}

/** 输入框里的 GB → 字节；空为 0。不是非负数时返回 null。 */
export function parseGb(text: string): number | null {
  const s = text.trim()
  if (!s) return 0
  const n = Number(s)
  return Number.isFinite(n) && n >= 0 ? Math.round(n * GiB) : null
}

export const splitIds = (s: string | undefined) => (s ?? "").split(",").map((x) => x.trim()).filter(Boolean)

export const errorText = (e: unknown, fallback: string) => (e instanceof Error && e.message ? e.message : fallback)
