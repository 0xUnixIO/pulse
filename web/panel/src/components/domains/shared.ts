import * as React from "react"

import type { Tone } from "@/components/status-badge"

// 字段以后端 crates/panel/src/http/domains.rs、cloudflare/mod.rs 为准。

/** 面板里登记的 Cloudflare 域名（zone）。cf_token 是后端遮住的样子，如 abcd****wxyz。 */
export type CfDomain = { id: string; cf_token: string; zone_id: string; zone_name: string; remark: string }

/** 令牌能管理的 zone（校验令牌时返回）。 */
export type CfZone = { id: string; name: string; status: string }

/** Cloudflare 上的一条解析记录。ttl 为 1 表示自动。 */
export type DnsRecord = { id: string; type: string; name: string; content: string; ttl: number; proxied: boolean; comment?: string | null }

/** 节点域名：Cloudflare 上 A/AAAA/CNAME 记录在面板里的副本，分配给节点后入站选接入域名时可选。node_id 为空表示未分配。 */
export type NodeDomain = {
  id: string
  node_id: string
  cf_domain_id: string
  fqdn: string
  record_type: string
  content: string
  proxied: boolean
  synced_at: string
}

export type NodeLite = { id: string; name: string; address: string; disabled: boolean }

export const errorText = (e: unknown, fallback = "操作失败") => (e instanceof Error ? e.message : fallback)

/** Cloudflare 的原始报错不好懂：令牌问题和网络问题换成一句说明，原文放在括号里方便排查。 */
export function cfErrorText(message: string): string {
  if (/\[(1000|6003|6111|9103|9106|9109|10000)\]/.test(message)) {
    return `Cloudflare 不接受这个令牌：可能填错了、已过期，或者没有这个域名的 DNS 权限。（${message}）`
  }
  if (message.includes("请求失败")) return `连不上 Cloudflare，请检查面板服务器的网络。（${message}）`
  return message
}

/** 能开 Cloudflare 代理、会进节点域名表的记录类型。 */
export const NODE_RECORD_TYPES = ["A", "AAAA", "CNAME"]
export const canProxy = (type: string) => NODE_RECORD_TYPES.includes(type)

export const TTL_OPTIONS = [1, 60, 120, 300, 600, 1800, 3600, 7200, 18000, 43200, 86400]

export function ttlLabel(ttl: number): string {
  if (ttl <= 1) return "自动"
  if (ttl < 60) return `${ttl} 秒`
  if (ttl < 3600) return ttl % 60 ? `${ttl} 秒` : `${ttl / 60} 分钟`
  if (ttl < 86400) return ttl % 3600 ? `${Math.round(ttl / 60)} 分钟` : `${ttl / 3600} 小时`
  return ttl % 86400 ? `${Math.round(ttl / 3600)} 小时` : `${ttl / 86400} 天`
}

/** 去掉 zone 后缀，根域名显示成 @（和 Cloudflare 控制台一致）。 */
export function shortName(name: string, zone: string): string {
  const n = name.toLowerCase()
  const z = zone.toLowerCase()
  if (n === z) return "@"
  return n.endsWith(`.${z}`) ? name.slice(0, -(z.length + 1)) : name
}

/** 名称输入框的值 → 完整域名。允许填 @、子域名或完整域名。 */
export function fullName(input: string, zone: string): string {
  const s = input.trim().replace(/\.$/, "")
  if (s === "@" || s.toLowerCase() === zone.toLowerCase()) return zone
  return s.toLowerCase().endsWith(`.${zone.toLowerCase()}`) ? s : `${s}.${zone}`
}

export function isIPv4(s: string) {
  const parts = s.split(".")
  return parts.length === 4 && parts.every((p) => /^\d{1,3}$/.test(p) && Number(p) <= 255)
}

export function isIPv6(s: string) {
  return s.includes(":") && /^[0-9a-f:.]+$/i.test(s) && (s.match(/::/g)?.length ?? 0) <= 1
}

const bare = (s: string) => s.trim().replace(/^\[|\]$/g, "").replace(/\.$/, "").toLowerCase()

export type DomainCheck = {
  tone: Tone
  text: string
  /** 悬停和分配对话框里的说明。 */
  detail: string
  /** 需要管理员处理（筛选"需处理"时显示）。 */
  attention: boolean
  /** 解析结果对应的节点，分配时默认选它。 */
  suggest?: NodeLite
}

/**
 * 核对节点域名：解析到的地址是不是分配的那个节点。
 * 节点地址可能是域名（如 cdn-hinet-01.example.net），这时用节点域名表里同名的 A/AAAA 记录推出它的 IP；
 * CNAME 也顺着节点域名表找到 IP。推不出来的标"无法核对"，不算问题。
 */
export function buildChecker(nodes: NodeLite[], domains: NodeDomain[]) {
  const byId = new Map(nodes.map((n) => [n.id, n]))
  const ipOfName = new Map<string, string>()
  for (const d of domains) if (d.record_type === "A" || d.record_type === "AAAA") ipOfName.set(bare(d.fqdn), bare(d.content))
  const nodeIp = (n: NodeLite) => {
    const a = bare(n.address)
    return isIPv4(a) || isIPv6(a) ? a : (ipOfName.get(a) ?? null)
  }
  const owners = new Map<string, NodeLite[]>()
  for (const n of nodes) {
    const ip = nodeIp(n)
    if (ip) owners.set(ip, [...(owners.get(ip) ?? []), n])
  }

  return (d: NodeDomain): DomainCheck => {
    const target = bare(d.content)
    const ip = d.record_type === "CNAME" ? (ipOfName.get(target) ?? null) : target
    const resolved = [
      ...(ip ? (owners.get(ip) ?? []) : []),
      ...nodes.filter((n) => d.record_type === "CNAME" && bare(n.address) === target),
    ]
    const node = d.node_id ? byId.get(d.node_id) : undefined

    if (!d.node_id) {
      const s = resolved[0]
      if (s) return { tone: "warning", text: "未分配", detail: `解析到「${s.name}」的地址，可以分配给它`, attention: true, suggest: s }
      return { tone: "muted", text: "未分配", detail: "入站选接入域名时，它不会出现在任何节点下", attention: false }
    }
    if (!node) return { tone: "destructive", text: "节点不存在", detail: "分配的节点已经不在了，请重新分配", attention: true }
    if (bare(d.fqdn) === bare(node.address)) return { tone: "success", text: "一致", detail: `这就是「${node.name}」的接入地址`, attention: false }
    if (resolved.some((n) => n.id === node.id)) return { tone: "success", text: "一致", detail: `解析到「${node.name}」的地址`, attention: false }
    if (resolved[0]) {
      const s = resolved[0]
      return { tone: "warning", text: "不一致", detail: `解析到的是「${s.name}」的地址，却分配给了「${node.name}」`, attention: true, suggest: s }
    }
    const own = nodeIp(node)
    // 节点只登记了一个地址：IPv6 记录没法和 IPv4 地址比
    if (ip && own && isIPv6(ip) === isIPv6(own)) {
      return { tone: "warning", text: "不一致", detail: `解析到 ${ip}，而「${node.name}」的地址是 ${own}`, attention: true }
    }
    return {
      tone: "muted",
      text: "无法核对",
      detail:
        d.record_type === "CNAME"
          ? `CNAME 指向 ${target}，面板里查不到它的 IP`
          : own
            ? `「${node.name}」只登记了 ${own}，没法核对 ${ip}`
            : `「${node.name}」的地址 ${node.address} 查不到 IP`,
      attention: false,
    }
  }
}

/** 对话框的开关状态：关闭时保留内容（不在关闭动画里闪成空白），每次打开换一个 key 让表单重置。 */
export function useDialogState<T>() {
  const [s, setS] = React.useState<{ value: T; open: boolean; key: number } | null>(null)
  const show = React.useCallback((value: T) => setS((p) => ({ value, open: true, key: (p?.key ?? 0) + 1 })), [])
  const close = React.useCallback(() => setS((p) => (p ? { ...p, open: false } : p)), [])
  return { value: s?.value, open: !!s?.open, key: s?.key ?? 0, show, close }
}
