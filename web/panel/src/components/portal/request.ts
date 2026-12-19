// 自助页和商店用的请求：这些接口不需要管理员登录。
// 不能用 @/lib/api：它会带上管理员令牌，并在 401（比如用户密码输错）时清掉管理员登录。

export class RequestError extends Error {
  /** HTTP 状态码；网络不通时为 0。 */
  readonly status: number
  /** 后端返回的原始错误文字（英文或中文）。 */
  readonly raw: string
  constructor(message: string, status: number, raw = "") {
    super(message)
    this.name = "RequestError"
    this.status = status
    this.raw = raw
  }
}

/** 后端的英文错误换成用户看得懂的话。中文的原样显示。 */
const FRIENDLY: [RegExp, string][] = [
  [/^invalid token$/i, "链接无效，可能已经更换过"],
  [/too many failed attempts/i, "尝试次数过多，请 15 分钟后再试"],
  [/^invalid credentials$/i, "用户名或密码错误"],
  [/password not set/i, "这个账户还没有设置密码，请用订阅链接进入，或联系客服设置密码"],
  [/username and password are required/i, "请填写用户名和密码"],
  [/password too long/i, "密码太长了"],
  [/has no sub_token/i, "账户还没有订阅链接，请联系客服"],
  [/^ticket is closed$/i, "工单已关闭，不能再回复"],
  [/^ticket not found$/i, "找不到这个工单"],
  [/title and content are required/i, "请填写标题和问题描述"],
  [/^content is required$/i, "请填写回复内容"],
  [/file too large/i, "图片太大了，单张不能超过 5 MB"],
  [/unsupported file type/i, "只支持 JPG、PNG、GIF、WebP 格式的图片"],
  [/too many images/i, "这个工单的图片已经到上限（20 张）"],
  [/^missing file$/i, "没有选择图片"],
  [/^host not found$/i, "这条线路已经不存在了，请刷新页面"],
  [/too many requests/i, "操作太频繁，请稍后再试"],
  [/payment not configured/i, "暂时无法在线付款，请联系客服"],
  [/plan is not available|plan not found/i, "这个套餐已经下架，请刷新后重新选择"],
  [/no stripe price configured/i, "这个套餐暂时无法购买，请联系客服"],
  [/^order not found$/i, "没有找到这笔订单"],
  [/quantity must be between/i, "购买数量要在 1 到 99 之间"],
  [/order amount is out of range/i, "订单金额太大，请减少数量"],
  [/invalid email/i, "邮箱格式不对"],
  [/^user not found$/i, "链接无效，可能已经更换过"],
]

function friendly(raw: string, status: number): string {
  for (const [re, msg] of FRIENDLY) if (re.test(raw)) return msg
  if (/[\u4e00-\u9fff]/.test(raw)) return raw
  if (status === 429) return "操作太频繁，请稍后再试"
  if (status === 422) return "付款页面创建失败，请稍后再试"
  if (status >= 500) return "服务器出了点问题，请稍后再试"
  if (status === 404) return "找不到要访问的内容"
  return raw || `请求失败（${status}）`
}

type Options = { method?: string; json?: unknown; form?: FormData; signal?: AbortSignal }

export async function request<T>(path: string, opts: Options = {}): Promise<T> {
  const hasBody = opts.json !== undefined || opts.form !== undefined
  let res: Response
  try {
    res = await fetch(path, {
      method: opts.method ?? (hasBody ? "POST" : "GET"),
      headers: opts.json !== undefined ? { "Content-Type": "application/json" } : undefined,
      body: opts.json !== undefined ? JSON.stringify(opts.json) : opts.form,
      signal: opts.signal,
    })
  } catch (e) {
    if (e instanceof DOMException && e.name === "AbortError") throw e
    throw new RequestError("网络连接失败，请检查网络后重试", 0)
  }
  const isJson = (res.headers.get("content-type") ?? "").includes("application/json")
  const data: unknown = isJson ? await res.json().catch(() => null) : null
  if (!res.ok) {
    const raw = data && typeof data === "object" && "error" in data && typeof data.error === "string" ? data.error : ""
    throw new RequestError(friendly(raw, res.status), res.status, raw)
  }
  // 返回的不是 JSON：多半是前面的代理没把请求转给面板
  if (!isJson) throw new RequestError("服务暂时不可用，请稍后再试", res.status)
  return data as T
}

export function errorText(e: unknown, fallback = "操作失败，请重试"): string {
  return e instanceof Error && e.message ? e.message : fallback
}

/**
 * 从用户粘贴的内容里取出订阅令牌：可以是整条订阅链接（…/sub/<令牌>）、
 * 个人主页链接（…/user/<令牌>）或令牌本身。与后端 extract_sub_token 一致。
 */
export function extractToken(raw: string): string {
  let v = raw.trim()
  // Clash 等专用链接把订阅链接放在 url= 参数里
  try {
    const inner = new URL(v).searchParams.get("url")
    const t = inner ? extractToken(inner) : ""
    if (t) return t
  } catch {
    // 不是完整网址，按下面的规则处理
  }
  const cut = v.search(/[?#]/)
  if (cut >= 0) v = v.slice(0, cut)
  v = v.replace(/\/+$/, "")
  for (const marker of ["/sub/", "/user/"]) {
    const i = v.lastIndexOf(marker)
    if (i >= 0) {
      v = v.slice(i + marker.length).split("/")[0] ?? ""
      break
    }
  }
  return /^[A-Za-z0-9_-]+$/.test(v) ? v : ""
}
