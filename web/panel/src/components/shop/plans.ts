// 商店接口（crates/panel/src/http/shop.rs）的类型和显示用的小函数。
import { formatBytes } from "@/lib/format"

export type ShopPlan = {
  id: string
  name: string
  description: string
  /** "subscription"（Stripe 按期自动扣款）或 "one_time" */
  type: string
  price_cents: number
  currency: string
  /** 字节；0 表示不限流量 */
  traffic_limit: number
  /** 0 表示长期有效 */
  duration_days: number
  /** -1 表示不限量 */
  stock_limit: number
  stock_sold: number
}

/** 一次最多买几份（后端 MAX_QUANTITY）。 */
export const MAX_QUANTITY = 99

export { formatMoney as formatPrice } from "@/lib/money"

export function trafficText(bytes: number, units = 1) {
  return bytes > 0 ? formatBytes(bytes * units) : "不限流量"
}

export function durationText(days: number, units = 1) {
  return days > 0 ? `${days * units} 天` : "长期有效"
}

/** 剩余库存；不限量时为 null。 */
export function stockLeft(p: ShopPlan) {
  return p.stock_limit < 0 ? null : Math.max(0, p.stock_limit - p.stock_sold)
}

export function isSubscription(p: ShopPlan) {
  return p.type === "subscription"
}
