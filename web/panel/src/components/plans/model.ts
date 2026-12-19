// 套餐、订单、Stripe 价格的类型和格式化。字段以后端 crates/panel/src/payment/model.rs 为准。

import type { Tone } from "@/components/status-badge"
import { formatMoney, minorDigits } from "@/lib/money"

export type PlanKind = "subscription" | "one_time"

export interface Plan {
  id: string
  name: string
  description: string
  /** "subscription"（Stripe 按周期自动扣款）或 "one_time"；空串按一次性处理。 */
  type: string
  price_cents: number
  currency: string
  stripe_price_id: string
  /** 字节，0 表示不限。 */
  traffic_limit: number
  /** 0 表示永久（不到期）。 */
  duration_days: number
  data_limit_reset_strategy: string
  /** 逗号分隔的用户组 id。 */
  user_group_ids: string
  sort_order: number
  enabled: boolean
  /** -1 表示不限量。 */
  stock_limit: number
  stock_sold: number
  created_at: string
}

export interface Order {
  id: string
  user_id: string
  plan_id: string
  email: string
  stripe_session_id: string
  stripe_subscription_id: string
  stripe_customer_id: string
  /** pending 待付款 / paid 已付款 / expired 结账页过期没付款 / failed 失败或订阅已结束。 */
  status: string
  amount_cents: number
  quantity: number
  currency: string
  created_at: string
  paid_at: string | null
  last_invoice_id: string
}

export interface StripePrice {
  id: string
  nickname: string
  unit_amount: number
  currency: string
  recurring: boolean
  product_name: string
}

export const RESET_ITEMS = [
  { label: "不重置", value: "no_reset" },
  { label: "每天", value: "day" },
  { label: "每周", value: "week" },
  { label: "每月", value: "month" },
  { label: "每年", value: "year" },
]

export function resetLabel(v: string): string {
  return RESET_ITEMS.find((i) => i.value === v)?.label ?? "不重置"
}

export function planKind(p: { type: string }): PlanKind {
  return p.type === "subscription" ? "subscription" : "one_time"
}

export const splitIds = (s: string) => s.split(",").map((x) => x.trim()).filter(Boolean)

// ── 金额 ────────────────────────────────────────────────────────

/** 最小单位金额 → 输入框里的数字（"8"、"8.5"）。 */
export function centsToInput(cents: number, currency: string): string {
  return String(cents / 10 ** minorDigits(currency))
}

/** 输入框里的金额 → 最小单位；格式不对返回 null。 */
export function inputToCents(v: string, currency: string): number | null {
  const d = minorDigits(currency)
  const re = d > 0 ? new RegExp(`^\\d+(\\.\\d{1,${d}})?$`) : /^\d+$/
  const s = v.trim()
  if (!re.test(s)) return null
  return Math.round(Number(s) * 10 ** d)
}

/** 按货币分别合计，如 "US$120.00 · HK$58.00"。 */
export function sumByCurrency(rows: { amount_cents: number; currency: string }[]): string {
  const sums = new Map<string, number>()
  for (const r of rows) {
    const c = (r.currency || "usd").toLowerCase()
    sums.set(c, (sums.get(c) ?? 0) + r.amount_cents)
  }
  return [...sums].map(([c, n]) => formatMoney(n, c)).join(" · ") || formatMoney(0, "usd")
}

// ── 状态 ────────────────────────────────────────────────────────

export function stockRemaining(p: Plan): number | null {
  return p.stock_limit === -1 ? null : p.stock_limit - p.stock_sold
}

/** 套餐在商店里的实际状态，带一句原因（悬停提示）。 */
export function planStatus(p: Plan): { tone: Tone; text: string; hint?: string } {
  if (!p.enabled) return { tone: "muted", text: "已下架", hint: "商店不显示，已买的用户不受影响" }
  const left = stockRemaining(p)
  if (left !== null && left <= 0) return { tone: "destructive", text: "已售罄", hint: "加大限量或改成不限量才能继续卖" }
  if (!p.stripe_price_id) return { tone: "warning", text: "缺 Stripe 价格", hint: "商店会显示，但下单会失败" }
  return { tone: "success", text: "在售" }
}

export function orderStatus(o: Order): { tone: Tone; text: string; hint?: string } {
  switch (o.status) {
    case "paid":
      return { tone: "success", text: "已付款" }
    case "pending":
      return { tone: "warning", text: "待付款", hint: "用户还在 Stripe 结账页，付款页 24 小时后过期" }
    case "expired":
      return { tone: "muted", text: "已过期", hint: "结账页过期，用户没有付款" }
    case "failed":
      return o.stripe_subscription_id && o.paid_at
        ? { tone: "muted", text: "订阅已结束", hint: "Stripe 订阅已取消或续费失败" }
        : { tone: "destructive", text: "失败", hint: "没能创建 Stripe 结账页" }
    default:
      return { tone: "muted", text: o.status || "未知" }
  }
}

/** 商店不向用户要邮箱，传给 Stripe 的是 `<用户名>@noreply.local`（新购时是付款后要开的用户名）。不是占位邮箱时返回空。 */
export function placeholderUsername(email: string): string {
  return /^(.+)@noreply\.local$/i.exec(email)?.[1] ?? ""
}

export { formatMoney, minorDigits }
