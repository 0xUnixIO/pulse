import * as React from "react"

import type { Tone } from "@/components/status-badge"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api, AuthError } from "@/lib/api"
import { getToken } from "@/lib/auth"
import type { Node } from "@/lib/types"

// ── 后端返回的结构（crates/panel/src/http/runtime.rs、nodes.rs）──────────

/** GET /v1/nodes/{id}/runtime：节点在线时由长连接上报。 */
export type RuntimeInfo = {
  available: boolean
  node_version?: string
  hostname?: string
  /** 如 x86_64-linux，决定升级时下载哪个文件。 */
  target?: string
  /** 节点连面板用的 IP。 */
  peer?: string
  connected_at?: string
  revision?: number
  applied_at?: string | null
  last_error?: string | null
  warnings?: string[] | null
}

/** GET /v1/nodes/{id}/runtime/status：直接问节点要的状态。 */
export type RuntimeStatus = {
  version: string
  /** Unix 毫秒。 */
  started_at: number
  revision: number
  last_apply_error?: string
  warnings?: string[]
  connections: number
  listeners: { tag: string; port: number; connections: number }[]
  certificates: { names: string[]; sha256: string }[]
}

/** /v1/nodes/metrics/stream 每 3 秒推一次所有在线节点的速率。 */
export type NodeMetrics = {
  node_id: string
  running: boolean
  upload_speed: number
  download_speed: number
  connections: number
}

export type EnrollToken = {
  token: string
  expires_at: string
  install_command: string
  manual_command: string
  server_url: string
}

/** GET /v1/system/geoip/lookup */
export type GeoInfo = {
  ip: string
  country_code: string
  country_name: string
  region: string
  city: string
  asn: number
  asn_org: string
}

// ── 状态 ─────────────────────────────────────────────────────────

/** 列表和详情共用的节点状态：停用 > 在线 > 待安装（从没连上过，地址还空着）> 离线。 */
export function nodeState(n: Pick<Node, "disabled" | "online" | "address">): { tone: Tone; text: string } {
  if (n.disabled) return { tone: "muted", text: "已停用" }
  if (n.online) return { tone: "success", text: "在线" }
  if (!n.address) return { tone: "info", text: "待安装" }
  return { tone: "destructive", text: "离线" }
}

export const toneText: Record<Tone, string> = {
  success: "",
  info: "",
  muted: "text-muted-foreground",
  warning: "text-warning",
  destructive: "text-destructive",
}

// ── 版本比较 ─────────────────────────────────────────────────────

function parseVersion(v: string | undefined | null): [number, number, number] | null {
  const m = /^v?(\d+)\.(\d+)\.(\d+)/.exec((v ?? "").trim())
  return m ? [Number(m[1]), Number(m[2]), Number(m[3])] : null
}

/**
 * 本机版本和 GitHub 最新发布的关系。
 * - upgrade：同一系列（主版本相同；0.x 时次版本也相同）里更新的版本，可以放心升级
 * - other-line：号更大但跨了系列，可能是另一代程序（目前 GitHub 最新仍是旧 Go 版 0.3.x，Rust 节点是 0.1.x）
 */
export type VersionRelation = "same" | "upgrade" | "other-line" | "older" | "unknown"

export function compareVersions(local: string | undefined | null, remote: string | undefined | null): VersionRelation {
  const a = parseVersion(local)
  const b = parseVersion(remote)
  if (!a || !b) return "unknown"
  const cmp = b[0] - a[0] || b[1] - a[1] || b[2] - a[2]
  if (cmp === 0) return "same"
  if (cmp < 0) return "older"
  const sameLine = a[0] === b[0] && (a[0] > 0 || a[1] === b[1])
  return sameLine ? "upgrade" : "other-line"
}

let releaseCache: { at: number; p: Promise<string> } | null = null

/** GitHub 上最新发布的版本号（后端缓存 10 分钟，这里也缓存，免得每次打开页面都问）。 */
export function fetchLatestRelease(force = false): Promise<string> {
  if (!force && releaseCache && Date.now() - releaseCache.at < 10 * 60_000) return releaseCache.p
  const p = api.get<{ latest: string; current: string }>("/system/update/check").then((r) => r.latest)
  releaseCache = { at: Date.now(), p }
  p.catch(() => {
    if (releaseCache?.p === p) releaseCache = null
  })
  return p
}

export function useLatestRelease() {
  const [latest, setLatest] = React.useState<string | null>(null)
  React.useEffect(() => {
    let alive = true
    fetchLatestRelease()
      .then((v) => alive && setLatest(v))
      .catch(() => {})
    return () => {
      alive = false
    }
  }, [])
  return latest
}

// ── 实时流（Server-Sent Events，要带登录令牌，所以用 fetch 读）────────────

export type StreamState = "idle" | "connecting" | "open" | "closed" | "error"

/** 订阅一个 SSE 接口；path 为 null 时不连。每条事件的 data 交给 onData。 */
export function useEventStream(path: string | null, onData: (data: string) => void) {
  const onAuthError = useAuthErrorHandler()
  const [state, setState] = React.useState<StreamState>("idle")
  const [error, setError] = React.useState<string | null>(null)
  const [attempt, setAttempt] = React.useState(0)
  const cb = React.useRef(onData)
  React.useEffect(() => {
    cb.current = onData
  })

  React.useEffect(() => {
    if (!path) {
      setState("idle")
      return
    }
    const ctrl = new AbortController()
    setState("connecting")
    setError(null)
    ;(async () => {
      try {
        const token = getToken()
        const res = await fetch(path, { headers: token ? { Authorization: `Bearer ${token}` } : {}, signal: ctrl.signal })
        if (res.status === 401) throw new AuthError("未登录，请先登录")
        if (!res.ok || !res.body) {
          const body = await res.json().catch(() => null)
          throw new Error(body?.error ?? `HTTP ${res.status}`)
        }
        setState("open")
        const reader = res.body.getReader()
        const decoder = new TextDecoder()
        let buf = ""
        for (;;) {
          const { done, value } = await reader.read()
          if (done) break
          buf += decoder.decode(value, { stream: true })
          let i: number
          while ((i = buf.indexOf("\n\n")) >= 0) {
            const block = buf.slice(0, i)
            buf = buf.slice(i + 2)
            // 以冒号开头的是保活注释；一个事件里的多行 data 按换行拼回去
            const data = block
              .split("\n")
              .filter((l) => l.startsWith("data:"))
              .map((l) => l.slice(l.startsWith("data: ") ? 6 : 5))
            if (data.length) cb.current(data.join("\n"))
          }
        }
        setState("closed")
      } catch (e) {
        if (ctrl.signal.aborted) return
        if (onAuthError(e)) return
        setError(e instanceof Error ? e.message : String(e))
        setState("error")
      }
    })()
    return () => ctrl.abort()
  }, [path, attempt, onAuthError])

  const reconnect = React.useCallback(() => setAttempt((a) => a + 1), [])
  return { state, error, reconnect }
}

/** 在线节点的实时速率；每次推送都是全部在线节点，直接整体替换。 */
export function useNodeMetrics(enabled: boolean) {
  const [metrics, setMetrics] = React.useState<Map<string, NodeMetrics>>(() => new Map())
  const { state, reconnect } = useEventStream(enabled ? "/v1/nodes/metrics/stream" : null, (data) => {
    try {
      const items = JSON.parse(data) as NodeMetrics[]
      setMetrics(new Map(items.map((m) => [m.node_id, m])))
    } catch {
      // 半截数据，等下一次
    }
  })
  // 被代理断开或出错时过 5 秒重连
  React.useEffect(() => {
    if (!enabled || (state !== "closed" && state !== "error")) return
    const t = setTimeout(reconnect, 5000)
    return () => clearTimeout(t)
  }, [enabled, state, reconnect])
  return metrics
}

/** 在线节点的运行信息（主要为了版本号）。离线节点没有。 */
export function useRuntimes(onlineIds: string[]) {
  const [runtimes, setRuntimes] = React.useState<Map<string, RuntimeInfo>>(() => new Map())
  const key = onlineIds.join(",")
  React.useEffect(() => {
    let alive = true
    const ids = key ? key.split(",") : []
    Promise.all(ids.map((id) => api.get<RuntimeInfo>(`/nodes/${id}/runtime`).then((r) => [id, r] as const).catch(() => null))).then((rows) => {
      if (!alive) return
      setRuntimes(new Map(rows.filter((r): r is readonly [string, RuntimeInfo] => !!r && r[1].available)))
    })
    return () => {
      alive = false
    }
  }, [key])
  return runtimes
}

/** 服务商链接只显示主机名，如 dmit.io。 */
export function providerHost(url: string) {
  try {
    return new URL(url).hostname.replace(/^www\./, "")
  } catch {
    return url.replace(/^https?:\/\//, "").split("/")[0]
  }
}
