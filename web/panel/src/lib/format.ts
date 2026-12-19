import { differenceInCalendarDays, format as fmt, formatDistanceToNowStrict, isValid, parseISO } from "date-fns"
import { zhCN } from "date-fns/locale"

/**
 * Format a byte count into a human-readable string.
 * e.g. 1536 → "1.5 KB", 1073741824 → "1 GB"
 */
export function formatBytes(bytes: number): string {
  if (bytes === 0) return "0 B";
  const k = 1024;
  const sizes = ["B", "KB", "MB", "GB", "TB", "PB"];
  const i = Math.floor(Math.log(Math.abs(bytes)) / Math.log(k));
  const idx = Math.min(i, sizes.length - 1);
  return parseFloat((bytes / Math.pow(k, idx)).toFixed(2)) + " " + sizes[idx];
}

/**
 * Format bytes/s into a human-readable speed string.
 * e.g. 1536 → "1.5 KB/s", 0 → "0 B/s"
 */
export function formatSpeed(bps: number): string {
  if (bps === 0) return "0 B/s";
  const k = 1024;
  const sizes = ["B/s", "KB/s", "MB/s", "GB/s"];
  const i = Math.min(Math.floor(Math.log(bps) / Math.log(k)), sizes.length - 1);
  return parseFloat((bps / Math.pow(k, i)).toFixed(1)) + " " + sizes[i];
}

/**
 * 生成 inbound 的附加标注后缀（紧跟在名称后面，空格分隔）。
 * 规则（按顺序拼接，均为可选）：
 *   - traffic_rate != 1 → [1.5x]
 * 后续在此处扩展新规则即可。
 */
export function inboundBadge(ib: { traffic_rate?: number }): string {
  const parts: string[] = [];
  if (ib.traffic_rate != null && ib.traffic_rate !== 1) {
    const r = parseFloat(ib.traffic_rate.toFixed(2));
    parts.push(`[${r}x]`);
  }
  return parts.length ? " " + parts.join(" ") : "";
}

/**
 * 根据 host 字段计算订阅显示名（镜像后端 buildName 逻辑）。
 * 优先使用 remark，其次拼接 country/region/network/entry，最后追加倍率标注。
 */
export function hostSubName(
  host: { remark?: string; country?: string; region?: string; network?: string; entry?: string; tags?: string },
  trafficRate?: number
): string {
  let name = "";
  if (host.remark) {
    name = host.remark;
  } else {
    const parts = [host.country, host.region, host.network, host.entry, host.tags].filter(Boolean);
    name = parts.join(" ");
  }
  // 与后端 subscription.rs 一致：总是去掉名称末尾已有的 "[Nx]"，倍率不是 1 时再按实际倍率加上
  name = name.trim().replace(/\s*\[\d+\.?\d*x\]$/, "")
  if (trafficRate != null && trafficRate !== 0 && trafficRate !== 1) {
    name += ` [${parseFloat(trafficRate.toFixed(2))}x]`
  }
  return name
}

/**
 * Compact byte formatting for chart axis labels.
 * e.g. 1073741824 → "1 GB"
 */
export function formatBytesCompact(bytes: number): string {
  if (bytes === 0) return "0";
  const k = 1024;
  const sizes = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.floor(Math.log(Math.abs(bytes)) / Math.log(k));
  const idx = Math.min(i, sizes.length - 1);
  const val = bytes / Math.pow(k, idx);
  return (val % 1 === 0 ? val.toString() : val.toFixed(1)) + " " + sizes[idx];
}

const CURRENCY_SYMBOL: Record<string, string> = { USD: "$", EUR: "€", CNY: "¥", HKD: "HK$", JPY: "¥", GBP: "£", TWD: "NT$" };
const PERIOD_LABEL: Record<number, string> = { 1: "月", 3: "季", 6: "半年", 12: "年" };

/** 机器价格：price_cents 为 null 时返回空串。例："$9.90/月"、"€8.95/月"、"$24.99/年"。 */
export function formatNodePrice(n: { price_cents: number | null; price_currency: string; price_period_months: number }): string {
  if (n.price_cents == null) return "";
  const sym = CURRENCY_SYMBOL[n.price_currency] ?? `${n.price_currency} `;
  const period = PERIOD_LABEL[n.price_period_months] ?? `${n.price_period_months}个月`;
  return `${sym}${(n.price_cents / 100).toFixed(2)}/${period}`;
}

// ── 日期 ────────────────────────────────────────────────────────

function asDate(v: string | Date | null | undefined): Date | null {
  if (!v) return null
  const d = typeof v === "string" ? parseISO(v) : v
  return isValid(d) ? d : null
}

/** 2026-12-19；空值返回 "—"。 */
export function formatDate(v: string | Date | null | undefined): string {
  const d = asDate(v)
  return d ? fmt(d, "yyyy-MM-dd") : "—"
}

/** 2026-12-19 14:05；今年内省略年份。 */
export function formatDateTime(v: string | Date | null | undefined): string {
  const d = asDate(v)
  if (!d) return "—"
  return fmt(d, d.getFullYear() === new Date().getFullYear() ? "MM-dd HH:mm" : "yyyy-MM-dd HH:mm")
}

/** "3 分钟前"、"2 天后"。 */
export function formatRelative(v: string | Date | null | undefined): string {
  const d = asDate(v)
  if (!d) return "—"
  return formatDistanceToNowStrict(d, { locale: zhCN, addSuffix: true })
}

/** 距今天还有几天（按日历日算，今天为 0，已过为负）；空值返回 null。 */
export function daysUntil(v: string | Date | null | undefined): number | null {
  const d = asDate(v)
  return d ? differenceInCalendarDays(d, new Date()) : null
}

/** 到期日的说明："永久"、"已过期 3 天"、"今天到期"、"还剩 12 天"。 */
export function expiryLabel(v: string | Date | null | undefined, never = "永久"): { text: string; tone: "muted" | "success" | "warning" | "destructive" } {
  const n = daysUntil(v)
  if (n == null) return { text: never, tone: "muted" }
  if (n < 0) return { text: `已过期 ${-n} 天`, tone: "destructive" }
  if (n === 0) return { text: "今天到期", tone: "warning" }
  if (n <= 7) return { text: `还剩 ${n} 天`, tone: "warning" }
  return { text: `还剩 ${n} 天`, tone: "success" }
}

export const GiB = 1024 ** 3
