/** 币种的小数位数：美元、港币 2 位，日元 0 位。金额都按最小单位（分）存。 */
export function minorDigits(currency: string): number {
  try {
    return new Intl.NumberFormat("en-US", { style: "currency", currency: currency.toUpperCase() }).resolvedOptions().maximumFractionDigits ?? 2
  } catch {
    return 2
  }
}

/** 最小单位金额 → "HK$12.00"、"US$8.00"、"¥800"。币种符号要能区分港币和美元，不能都写成 "$"。 */
export function formatMoney(cents: number, currency: string): string {
  const c = (currency || "usd").toUpperCase()
  const d = minorDigits(c)
  const amount = cents / 10 ** d
  try {
    return new Intl.NumberFormat("zh-CN", { style: "currency", currency: c, minimumFractionDigits: d, maximumFractionDigits: d }).format(amount)
  } catch {
    return `${amount.toFixed(d)} ${c}`
  }
}
