import { hostSubName } from "@/lib/format"
import type { Host, Inbound, Node, RelayTarget, UserGroup } from "@/lib/types"

/** 入站页用到的全部数据。 */
export type InboundsData = {
  inbounds: Inbound[]
  userCounts: Record<string, number>
  nodes: Node[]
  hosts: Host[]
  relayTargets: RelayTarget[]
  groups: UserGroup[]
}

export type Section = "basic" | "route" | "limits" | "hosts" | "access"

export const SECTIONS: { id: Section; label: string }[] = [
  { id: "basic", label: "基本" },
  { id: "route", label: "路由" },
  { id: "limits", label: "计费与限速" },
  { id: "hosts", label: "接入地址" },
  { id: "access", label: "可用用户" },
]

export const sectionId = (s: Section) => `inbound-section-${s}`

// ── Shadowsocks 2022 ────────────────────────────────────────────

/** 节点支持的加密方式（只有 2022 版），第一个是默认。 */
export const SS_METHODS = ["2022-blake3-aes-128-gcm", "2022-blake3-aes-256-gcm", "2022-blake3-chacha20-poly1305"] as const
export const DEFAULT_SS_METHOD: string = SS_METHODS[0]

/** 服务端密钥的字节数：aes-128 是 16，其余 32（与后端校验一致）。 */
export const ssKeyBytes = (method: string) => (method === DEFAULT_SS_METHOD ? 16 : 32)

export function newSsKey(method: string) {
  const bytes = crypto.getRandomValues(new Uint8Array(ssKeyBytes(method)))
  return btoa(String.fromCharCode(...bytes))
}

/** 标准 base64（要带补齐的 =）解出来的字节数；格式不对返回 null。 */
export function ssKeyLength(key: string): number | null {
  const k = key.trim()
  if (!k || k.length % 4 !== 0 || !/^[A-Za-z0-9+/]+={0,2}$/.test(k)) return null
  try {
    return atob(k).length
  } catch {
    return null
  }
}

export function randomPort(used: Set<number>) {
  for (;;) {
    const p = 10000 + Math.floor(Math.random() * 55536)
    if (!used.has(p)) return p
  }
}

// ── 节点、中转 ──────────────────────────────────────────────────

/** 节点的 TLS 入口端口：AnyTLS 的客户端连这个端口。 */
export const entryPort = (n: Node | undefined) => n?.https_port || 443

/** 节点上接收中转的入站：端口最小的 Shadowsocks 入站（面板自动选）。 */
export function relayReceiver(inbounds: Inbound[], nodeId: string): Inbound | undefined {
  return inbounds
    .filter((i) => i.node_id === nodeId && i.protocol === "shadowsocks" && i.port > 0)
    .sort((a, b) => a.port - b.port || a.id.localeCompare(b.id))[0]
}

/** 中转线路现在为什么不通；通的话返回 null。 */
export function relayProblem(ib: Inbound, nodes: Node[], inbounds: Inbound[]): string | null {
  if (!ib.relay_to) return null
  const landing = nodes.find((n) => n.id === ib.relay_to)
  if (!landing) return "落地节点已不存在"
  if (landing.id === ib.node_id) return "不能中转到自己所在的节点"
  if (landing.disabled) return `落地节点 ${landing.name} 已停用`
  if (!relayReceiver(inbounds, landing.id)) return `落地节点 ${landing.name} 上没有 Shadowsocks 入站接收中转`
  return null
}

/**
 * 删掉（或移走）这个入站后会断掉的中转线路：它是落地唯一的 Shadowsocks 入站、又有中转指向这个节点。
 * 与后端 `ensure_relay_receivers` 的判断相同。
 */
export function relaysBrokenWithout(ib: Inbound, inbounds: Inbound[]): Inbound[] {
  if (ib.protocol !== "shadowsocks" || ib.port <= 0) return []
  const others = inbounds.filter((i) => i.id !== ib.id)
  if (relayReceiver(others, ib.node_id)) return []
  return others.filter((i) => i.relay_to === ib.node_id)
}

// ── 计费、限速 ──────────────────────────────────────────────────

export const formatRate = (r: number) => `×${parseFloat(r.toFixed(2))}`

/** MiB → GB（1 GB = 1024 MiB），保留两位小数。 */
export const mibToGb = (mb: number) => Math.round((mb / 1024) * 100) / 100

/** 列表里的限速摘要。 */
export function limitSummary(ib: Inbound): string[] {
  const out: string[] = []
  if (ib.user_speed_mbps) out.push(`限速 ${ib.user_speed_mbps} Mbps`)
  if (ib.user_burst_mb && ib.user_burst_mbps) out.push(`高速 ${mibToGb(ib.user_burst_mb)} GB，之后 ${ib.user_burst_mbps} Mbps`)
  return out
}

// ── 接入地址 ────────────────────────────────────────────────────

export const isIp = (s: string) => /^\d{1,3}(\.\d{1,3}){3}$/.test(s) || s.includes(":")

/** 订阅里显示的名字（与后端 display_name 相同，不含同名编号）。 */
export function subName(h: Pick<Host, "remark" | "country" | "region" | "network" | "entry" | "tags" | "address">, rate: number, tag = "") {
  // 先不带倍率拼，空了再退回标签或地址，最后统一加倍率
  const named = hostSubName(h).trim()
  return hostSubName({ remark: named || tag || h.address }, rate)
}

// ── 用户组 ──────────────────────────────────────────────────────

export const splitIds = (s: string | undefined) => (s ?? "").split(",").map((x) => x.trim()).filter(Boolean)

export const groupsWith = (groups: UserGroup[], inboundId: string) => groups.filter((g) => splitIds(g.inbound_ids).includes(inboundId))

// ── 后端错误 ────────────────────────────────────────────────────

export type FieldKey =
  | "node_id"
  | "protocol"
  | "port"
  | "method"
  | "password"
  | "relay_to"
  | "rate"
  | "speed"
  | "burstGb"
  | "burstMbps"
  | "forwarders"
  | "site"

/**
 * 把后端的英文错误换成能看懂的中文，并指出是哪个字段。
 * `nameOfTag` 把入站标签换成订阅名，错误里提到别的入站时用。
 */
export function explainError(e: unknown, nameOfTag: (tag: string) => string = (t) => t): { field?: FieldKey; text: string } {
  const msg = e instanceof Error ? e.message : String(e)
  const names = (list: string | undefined = "") =>
    list
      .split(",")
      .map((t) => `「${nameOfTag(t.trim())}」`)
      .join("、")
  let m: RegExpMatchArray | null
  if (msg === "node_id and protocol are required") return { field: "node_id", text: "请选择节点" }
  if (msg === "node not found") return { field: "node_id", text: "这个节点已不存在，可能刚被删除" }
  if (msg === "port must be between 1 and 65535") return { field: "port", text: "端口要在 1–65535 之间" }
  if ((m = msg.match(/^port (\d+) is already used by inbound (.+) on this node$/)))
    return { field: "port", text: `端口 ${m[1]} 已被本节点的${names(m[2])}占用` }
  if (msg === "only anytls inbounds can relay") return { field: "relay_to", text: "只有 AnyTLS 入站能中转" }
  if (msg.startsWith("unsupported shadowsocks method")) return { field: "method", text: "节点不支持这种加密方式" }
  if ((m = msg.match(/^invalid shadowsocks password: must be a base64 key of (\d+) bytes/)))
    return { field: "password", text: `密钥要是 ${m[1]} 字节的 base64，点"重新生成"即可` }
  if (msg.startsWith("unsupported protocol")) return { field: "protocol", text: "只支持 AnyTLS 和 Shadowsocks 2022" }
  if (msg.startsWith("user_speed_mbps")) return { field: "speed", text: "每用户限速要在 1–100000 Mbps 之间" }
  if ((m = msg.match(/^forwarders: (.+) is too wide \(at least \/(\d+)\)$/)))
    return { field: "forwarders", text: `${m[1]} 范围太大，至少要 /${m[2]}` }
  if ((m = msg.match(/^forwarders: (.+) is not an IP address or CIDR$/))) return { field: "forwarders", text: `${m[1]} 不是 IP 或网段` }
  if (msg === "forwarders: at most 64 entries") return { field: "forwarders", text: "最多 64 条" }
  if (msg === "site must be a domain name") return { field: "site", text: "填一个域名，不带 https:// 和端口" }
  if (msg.startsWith("user_burst_mb and user_burst_mbps")) return { field: "burstGb", text: "额度和用完后的限速要一起填" }
  if (msg.startsWith("user_burst_mbps")) return { field: "burstMbps", text: "用完后的限速要在 1–100000 Mbps 之间" }
  if (msg.startsWith("user_burst_mb")) return { field: "burstGb", text: "高速额度超出范围（最多约 97000 GB）" }
  if (msg === "an inbound cannot relay to its own node") return { field: "relay_to", text: "不能中转到自己所在的节点" }
  if (msg === "relay target node not found") return { field: "relay_to", text: "落地节点已不存在，可能刚被删除" }
  if (msg === "the landing node has no shadowsocks inbound to receive relayed connections")
    return { field: "relay_to", text: "落地节点上没有 Shadowsocks 入站接收中转，先在落地上加一个" }
  if ((m = msg.match(/^the landing node would have no shadowsocks inbound to receive relays from: (.+); change those relays first$/)))
    return {
      field: "node_id",
      text: `落地节点上要留一个 Shadowsocks 入站接收中转：${names(m[1])}经它落地。先把这些线路改成直连或换个落地`,
    }
  if ((m = msg.match(/^tag (.+) is already used on this node$/))) return { text: `本节点已有标签为 ${m[1]} 的入站` }
  if (msg === "inbound not found") return { text: "这个入站已不存在，刷新页面看看" }
  if (msg === "host not found") return { text: "这个接入地址已不存在，刷新页面看看" }
  if (msg === "inbound_id and address are required") return { text: "接入地址要填地址" }
  return { text: msg || "操作失败" }
}
