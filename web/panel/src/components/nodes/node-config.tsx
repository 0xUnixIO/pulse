import * as React from "react"
import { ChevronRightIcon, RotateCwIcon } from "lucide-react"

import { CopyButton } from "@/components/copy-button"
import { LoadError } from "@/components/load-error"
import { Notice } from "@/components/nodes/notice"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible"
import { Skeleton } from "@/components/ui/skeleton"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import type { Node } from "@/lib/types"

/** GET /v1/nodes/{id}/runtime/config 里 config 的一部分（pulse_api::config::NodeConfig）。 */
type NodeConfig = {
  revision: number
  listeners: { tag: string; port: number; kind: string }[]
  inbounds: { tag: string; protocol: string }[]
  users: unknown[]
  certificates?: { names: string[] }[]
}

const KIND: Record<string, string> = { tls: "TLS 入口", shadowsocks: "Shadowsocks", tsubasa: "Tsubasa UDP", forward: "端口转发" }
const PROTOCOL: Record<string, string> = { anytls: "AnyTLS", nyx: "Nyx", shadowsocks: "Shadowsocks", tsubasa: "Tsubasa" }

/**
 * 面板此刻会下发给这台节点的配置。离线也能看（是面板算出来的，不是从节点读的）。
 * 原文含 Shadowsocks 密钥和每个用户的连接密钥（后端只隐藏了证书私钥），默认折叠。
 */
export function NodeConfigView({ node }: { node: Node }) {
  const onAuthError = useAuthErrorHandler()
  const [data, setData] = React.useState<{ text: string; cfg: NodeConfig | null; warnings: string[] } | null>(null)
  const [error, setError] = React.useState<string | null>(null)
  const [loading, setLoading] = React.useState(false)

  const load = React.useCallback(async () => {
    setLoading(true)
    try {
      const r = await api.get<{ config: string; warnings?: string[] | null }>(`/nodes/${node.id}/runtime/config`)
      let cfg: NodeConfig | null = null
      try {
        cfg = JSON.parse(r.config) as NodeConfig
      } catch {
        cfg = null
      }
      setData({ text: r.config, cfg, warnings: r.warnings ?? [] })
      setError(null)
    } catch (e) {
      if (!onAuthError(e)) setError(e instanceof Error ? e.message : "加载失败")
    } finally {
      setLoading(false)
    }
  }, [node.id, onAuthError])

  React.useEffect(() => {
    load()
  }, [load])

  if (error && !data) return <LoadError message={error} onRetry={load} />
  if (!data) return <Skeleton className="h-48 w-full" />

  const { cfg } = data
  const byProtocol = new Map<string, number>()
  for (const ib of cfg?.inbounds ?? []) byProtocol.set(ib.protocol, (byProtocol.get(ib.protocol) ?? 0) + 1)
  const certNames = (cfg?.certificates ?? []).flatMap((c) => c.names)

  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="text-sm text-muted-foreground">
          面板此刻会下发给这台节点的配置{node.disabled ? "（节点已停用，实际不会下发）" : ""}。
        </p>
        <Button variant="outline" size="sm" onClick={load} disabled={loading}>
          <RotateCwIcon data-icon="inline-start" className={loading ? "animate-spin" : undefined} />
          刷新
        </Button>
      </div>

      {data.warnings.length ? (
        <Notice tone="warning" title={`${data.warnings.length} 条配置警告`}>
          <ul className="list-disc space-y-0.5 pl-4">
            {data.warnings.map((w, i) => (
              <li key={i}>{w}</li>
            ))}
          </ul>
        </Notice>
      ) : null}

      {cfg ? (
        <dl className="grid gap-x-6 gap-y-3 rounded-lg border p-4 text-sm sm:grid-cols-[auto_1fr]">
          <dt className="text-muted-foreground">监听端口</dt>
          <dd className="flex flex-wrap gap-1.5">
            {cfg.listeners.length ? (
              cfg.listeners.map((l) => (
                <Badge key={l.tag} variant="outline" className="font-normal">
                  <span className="font-mono tabular-nums">{l.port}</span>
                  {KIND[l.kind] ?? l.kind}
                </Badge>
              ))
            ) : (
              <span className="text-muted-foreground">没有（这台节点上还没有线路）</span>
            )}
          </dd>
          <dt className="text-muted-foreground">入站</dt>
          <dd>
            {cfg.inbounds.length} 个
            {byProtocol.size ? (
              <span className="text-muted-foreground">
                （{[...byProtocol].map(([p, n]) => `${PROTOCOL[p] ?? p} ${n}`).join("，")}；含从其他节点中转来的）
              </span>
            ) : null}
          </dd>
          <dt className="text-muted-foreground">用户</dt>
          <dd className="tabular-nums">{cfg.users.length} 人</dd>
          <dt className="text-muted-foreground">证书</dt>
          <dd className="font-mono text-xs break-all">{certNames.length ? certNames.join("、") : <span className="font-sans text-sm text-muted-foreground">没有</span>}</dd>
          <dt className="text-muted-foreground">配置版本</dt>
          <dd className="tabular-nums">{cfg.revision || <span className="text-muted-foreground">节点在线时才有</span>}</dd>
        </dl>
      ) : null}

      <Collapsible>
        <CollapsibleTrigger render={<Button variant="ghost" className="-ml-2.5 data-[panel-open]:[&_svg]:rotate-90" />}>
          <ChevronRightIcon data-icon="inline-start" className="transition-transform" />
          完整配置（JSON）
        </CollapsibleTrigger>
        <CollapsibleContent className="flex flex-col gap-2 pt-2">
          <p className="text-sm text-muted-foreground">含 Shadowsocks 密钥和每个用户的连接密钥，不要截图外传；证书私钥已隐藏。</p>
          <div className="relative rounded-lg border bg-muted/40">
            <pre className="max-h-[60vh] overflow-auto p-3 pr-12 font-mono text-xs leading-relaxed">{data.text}</pre>
            <CopyButton value={data.text} label="复制完整配置" className="absolute top-1.5 right-1.5" />
          </div>
        </CollapsibleContent>
      </Collapsible>
    </div>
  )
}
