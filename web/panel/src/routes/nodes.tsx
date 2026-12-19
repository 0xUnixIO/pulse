import * as React from "react"
import { Link } from "@tanstack/react-router"
import { ArrowDownIcon, ArrowUpIcon, ExternalLinkIcon, PlusIcon, RefreshCwIcon, SearchIcon, ServerIcon } from "lucide-react"

import { LoadError } from "@/components/load-error"
import { InstallDialog } from "@/components/nodes/install-dialog"
import { NodeMenu, useNodeActions } from "@/components/nodes/node-actions"
import {
  compareVersions,
  nodeState,
  providerHost,
  toneText,
  useLatestRelease,
  useNodeMetrics,
  useRuntimes,
  type NodeMetrics,
} from "@/components/nodes/node-api"
import { NodeSheet } from "@/components/nodes/node-sheet"
import { Page, PageHeader, TableFrame, Toolbar } from "@/components/page"
import { StatusBadge } from "@/components/status-badge"
import { Button } from "@/components/ui/button"
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty"
import { InputGroup, InputGroupAddon, InputGroupInput } from "@/components/ui/input-group"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Skeleton } from "@/components/ui/skeleton"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import { expiryLabel, formatDate, formatNodePrice, formatSpeed } from "@/lib/format"
import { useLines } from "@/lib/lines"
import { cn } from "@/lib/utils"
import type { Node, NodesResponse } from "@/lib/types"

type StatusFilter = "all" | "online" | "offline" | "disabled"
const STATUS_ITEMS: { label: string; value: StatusFilter }[] = [
  { label: "全部状态", value: "all" },
  { label: "在线", value: "online" },
  { label: "离线", value: "offline" },
  { label: "已停用", value: "disabled" },
]

/** 在线状态来自面板和节点的长连接，隔一会儿刷新一次。 */
const POLL_MS = 10_000

export default function NodesPage() {
  const onAuthError = useAuthErrorHandler()
  const { lines, loading: linesLoading, reload: reloadLines } = useLines()
  const [nodes, setNodes] = React.useState<Node[] | null>(null)
  const [loadError, setLoadError] = React.useState<string | null>(null)
  const [query, setQuery] = React.useState("")
  const [status, setStatus] = React.useState<StatusFilter>("all")
  const [editing, setEditing] = React.useState<{ node: Node | null } | null>(null)
  const [installing, setInstalling] = React.useState<{ node: Node; fresh: boolean } | null>(null)

  const load = React.useCallback(
    async (silent = false) => {
      try {
        const r = await api.get<NodesResponse>("/nodes")
        setNodes(r.nodes)
        setLoadError(null)
      } catch (e) {
        if (!onAuthError(e) && !silent) setLoadError(e instanceof Error ? e.message : "加载失败")
      }
    },
    [onAuthError]
  )

  React.useEffect(() => {
    load()
    const t = setInterval(() => load(true), POLL_MS)
    return () => clearInterval(t)
  }, [load])

  const live = React.useMemo(() => nodes?.filter((n) => n.online).map((n) => n.id) ?? [], [nodes])
  const runtimes = useRuntimes(live)
  const metrics = useNodeMetrics(live.length > 0)
  const latest = useLatestRelease()
  const actions = useNodeActions(() => load(true))

  const lineCount = React.useMemo(() => {
    const m = new Map<string, number>()
    for (const l of lines) m.set(l.inbound.node_id, (m.get(l.inbound.node_id) ?? 0) + 1)
    return m
  }, [lines])

  const shown = React.useMemo(() => {
    const q = query.trim().toLowerCase()
    return (nodes ?? [])
      .filter((n) => !q || [n.name, n.address, n.remark].some((s) => s.toLowerCase().includes(q)))
      .filter((n) => {
        if (status === "online") return n.online && !n.disabled
        if (status === "offline") return !n.online && !n.disabled
        if (status === "disabled") return n.disabled
        return true
      })
      .sort((a, b) => Number(a.disabled) - Number(b.disabled))
  }, [nodes, query, status])

  const addButton = (
    <Button onClick={() => setEditing({ node: null })}>
      <PlusIcon data-icon="inline-start" />
      添加节点
    </Button>
  )

  return (
    <Page>
      <PageHeader
        title="节点"
        description="每台机器上跑一个节点程序。线路和用户有改动时，面板会自动把配置下发给在线节点。"
        actions={
          <>
            <Button variant="outline" onClick={actions.reapplyAll}>
              <RefreshCwIcon data-icon="inline-start" />
              全部重新下发
            </Button>
            {addButton}
          </>
        }
      />

      {loadError && nodes === null ? (
        <LoadError message={loadError} onRetry={() => load()} />
      ) : nodes === null ? (
        <TableFrame>
          <div className="flex flex-col gap-3 p-4">
            {Array.from({ length: 5 }, (_, i) => (
              <Skeleton key={i} className="h-10 w-full" />
            ))}
          </div>
        </TableFrame>
      ) : nodes.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <ServerIcon />
            </EmptyMedia>
            <EmptyTitle>还没有节点</EmptyTitle>
            <EmptyDescription>添加一台机器，面板会给出安装命令；在机器上运行后它就会接入。</EmptyDescription>
          </EmptyHeader>
          <EmptyContent>{addButton}</EmptyContent>
        </Empty>
      ) : (
        <>
          <Toolbar>
            <InputGroup className="w-full sm:w-64">
              <InputGroupInput
                type="search"
                placeholder="搜索名称、地址、备注"
                aria-label="搜索节点"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
              />
              <InputGroupAddon>
                <SearchIcon />
              </InputGroupAddon>
            </InputGroup>
            <Select items={STATUS_ITEMS} value={status} onValueChange={(v) => setStatus((v as StatusFilter | null) ?? "all")}>
              <SelectTrigger aria-label="按状态筛选" className="w-28">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {STATUS_ITEMS.map((i) => (
                  <SelectItem key={i.value} value={i.value}>
                    {i.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <p className="ml-auto text-sm text-muted-foreground tabular-nums" aria-live="polite">
              {shown.length === nodes.length ? `共 ${nodes.length} 台` : `${shown.length} / ${nodes.length} 台`} · {live.length} 台在线
            </p>
          </Toolbar>

          <TableFrame>
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>名称</TableHead>
                  <TableHead>状态</TableHead>
                  <TableHead className="hidden md:table-cell">实时</TableHead>
                  <TableHead className="hidden text-right lg:table-cell">线路</TableHead>
                  <TableHead>到期</TableHead>
                  <TableHead className="hidden text-right md:table-cell">价格</TableHead>
                  <TableHead className="hidden xl:table-cell">服务商</TableHead>
                  <TableHead className="hidden lg:table-cell">版本</TableHead>
                  <TableHead className="w-12">
                    <span className="sr-only">操作</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {shown.length === 0 ? (
                  <TableRow>
                    <TableCell colSpan={9} className="py-10 text-center text-muted-foreground">
                      没有符合条件的节点
                    </TableCell>
                  </TableRow>
                ) : (
                  shown.map((n) => {
                    const state = nodeState(n)
                    const exp = expiryLabel(n.expire_at, "未设置")
                    const version = runtimes.get(n.id)?.node_version
                    const price = formatNodePrice(n)
                    return (
                      <TableRow key={n.id} className={cn(n.disabled && "text-muted-foreground")}>
                        <TableCell className="max-w-64">
                          <Link
                            to="/panel/nodes/$nodeId"
                            params={{ nodeId: n.id }}
                            className="font-medium underline-offset-4 hover:underline focus-visible:underline focus-visible:outline-none"
                          >
                            {n.name}
                          </Link>
                          <div className="truncate text-xs text-muted-foreground" title={[n.address, n.remark].filter(Boolean).join(" · ")}>
                            <span className="font-mono">{n.address || "地址待接入后自动填入"}</span>
                            {n.remark ? ` · ${n.remark}` : null}
                          </div>
                        </TableCell>
                        <TableCell>
                          <StatusBadge tone={state.tone}>{state.text}</StatusBadge>
                        </TableCell>
                        <TableCell className="hidden md:table-cell">
                          <Speed m={n.online ? metrics.get(n.id) : undefined} />
                        </TableCell>
                        <TableCell className="hidden text-right tabular-nums lg:table-cell">{lineCount.get(n.id) ?? 0}</TableCell>
                        <TableCell>
                          <span
                            className={cn("whitespace-nowrap", toneText[exp.tone])}
                            title={n.expire_at ? `${formatDate(n.expire_at)} 到期` : undefined}
                          >
                            {exp.text}
                          </span>
                        </TableCell>
                        <TableCell className="hidden text-right tabular-nums md:table-cell">
                          {price || <span className="text-muted-foreground">—</span>}
                        </TableCell>
                        <TableCell className="hidden xl:table-cell">
                          {n.panel_url ? (
                            <a
                              href={n.panel_url}
                              target="_blank"
                              rel="noopener noreferrer"
                              className="inline-flex items-center gap-1 text-muted-foreground underline-offset-4 hover:text-foreground hover:underline"
                              aria-label={`打开 ${n.name} 的服务商控制台（新窗口）`}
                            >
                              {providerHost(n.panel_url)}
                              <ExternalLinkIcon className="size-3" aria-hidden />
                            </a>
                          ) : (
                            <span className="text-muted-foreground">—</span>
                          )}
                        </TableCell>
                        <TableCell className="hidden lg:table-cell">
                          {version ? (
                            <span className="font-mono text-xs">
                              {version}
                              {compareVersions(version, latest) === "upgrade" ? (
                                <span className="ml-1.5 font-sans text-muted-foreground">可更新到 {latest}</span>
                              ) : null}
                            </span>
                          ) : (
                            <span className="text-muted-foreground">—</span>
                          )}
                        </TableCell>
                        <TableCell>
                          <NodeMenu
                            node={n}
                            version={version}
                            actions={actions}
                            lines={linesLoading ? null : lines}
                            onEdit={() => setEditing({ node: n })}
                            onInstall={() => setInstalling({ node: n, fresh: false })}
                            onDeleted={async () => {
                              await Promise.all([load(true), reloadLines()])
                            }}
                          />
                        </TableCell>
                      </TableRow>
                    )
                  })
                )}
              </TableBody>
            </Table>
          </TableFrame>
        </>
      )}

      <NodeSheet
        state={editing}
        onOpenChange={(open) => !open && setEditing(null)}
        onSaved={async (node, created) => {
          setEditing(null)
          await load(true)
          if (created) setInstalling({ node, fresh: true })
        }}
      />
      <InstallDialog
        node={installing?.node ?? null}
        showDetailLink={installing?.fresh}
        onOpenChange={(open) => {
          if (!open) {
            setInstalling(null)
            load(true)
          }
        }}
      />
    </Page>
  )
}

/** 上下行速率和连接数；离线或还没采到时显示破折号。 */
function Speed({ m }: { m: NodeMetrics | undefined }) {
  if (!m) return <span className="text-muted-foreground">—</span>
  return (
    <div className="flex flex-col text-xs tabular-nums whitespace-nowrap">
      <span className="inline-flex items-center gap-2">
        <span className="inline-flex items-center gap-0.5">
          <ArrowUpIcon className="size-3 text-muted-foreground" aria-hidden />
          <span className="sr-only">上行</span>
          {formatSpeed(m.upload_speed)}
        </span>
        <span className="inline-flex items-center gap-0.5">
          <ArrowDownIcon className="size-3 text-muted-foreground" aria-hidden />
          <span className="sr-only">下行</span>
          {formatSpeed(m.download_speed)}
        </span>
      </span>
      <span className="text-muted-foreground">{m.connections} 个连接</span>
    </div>
  )
}
