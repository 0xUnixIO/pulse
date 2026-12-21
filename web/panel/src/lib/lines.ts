import * as React from "react"

import { api } from "@/lib/api"
import { hostSubName } from "@/lib/format"
import type { Host, HostsResponse, Inbound, InboundsResponse, Node, NodesResponse } from "@/lib/types"

/** 一条线路 = 一个入站，带上用户在订阅里看到的名字和所在节点。 */
export type Line = {
  id: string
  /** 订阅里的名字（取第一个接入地址的备注）；没有接入地址时用协议和端口。 */
  label: string
  inbound: Inbound
  node: Node | undefined
  /** 中转线路的落地节点。 */
  relay: Node | undefined
  hosts: Host[]
  /** 有多少用户能用这条线路。 */
  users: number
}

export function protocolLabel(ib: Pick<Inbound, "protocol" | "port">) {
  if (ib.protocol === "shadowsocks") return `SS :${ib.port}`
  if (ib.protocol === "tsubasa") return `Tsubasa :${ib.port}`
  if (ib.protocol === "nyx") return "Nyx"
  return "AnyTLS"
}

export function buildLines(inbounds: Inbound[], nodes: Node[], hosts: Host[], userCounts: Record<string, number> = {}): Line[] {
  const byNode = new Map(nodes.map((n) => [n.id, n]))
  const hostsBy = new Map<string, Host[]>()
  for (const h of hosts) hostsBy.set(h.inbound_id, [...(hostsBy.get(h.inbound_id) ?? []), h])
  return inbounds.map((ib) => {
    const hs = hostsBy.get(ib.id) ?? []
    const first = hs[0]
    return {
      id: ib.id,
      label: first ? hostSubName(first) || protocolLabel(ib) : protocolLabel(ib),
      inbound: ib,
      node: byNode.get(ib.node_id),
      relay: ib.relay_to ? byNode.get(ib.relay_to) : undefined,
      hosts: hs,
      users: userCounts[ib.id] ?? 0,
    }
  })
}

/** 取线路、节点和接入地址；多个页面共用。 */
export function useLines() {
  const [state, setState] = React.useState<{ lines: Line[]; nodes: Node[]; hosts: Host[]; loading: boolean; error: string | null }>({
    lines: [],
    nodes: [],
    hosts: [],
    loading: true,
    error: null,
  })
  const reload = React.useCallback(async () => {
    try {
      const [ib, n, h] = await Promise.all([
        api.get<InboundsResponse>("/inbounds"),
        api.get<NodesResponse>("/nodes"),
        api.get<HostsResponse>("/hosts"),
      ])
      setState({
        lines: buildLines(ib.inbounds, n.nodes, h.hosts, ib.user_counts),
        nodes: n.nodes,
        hosts: h.hosts,
        loading: false,
        error: null,
      })
    } catch (e) {
      setState((s) => ({ ...s, loading: false, error: e instanceof Error ? e.message : String(e) }))
    }
  }, [])
  React.useEffect(() => {
    reload()
  }, [reload])
  return { ...state, reload }
}
