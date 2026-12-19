import * as React from "react"
import { Link, useNavigate, useParams } from "@tanstack/react-router"
import {
  ArrowDownIcon,
  ArrowLeftIcon,
  ArrowUpIcon,
  ExternalLinkIcon,
  PencilIcon,
  PowerIcon,
  RefreshCwIcon,
  ServerOffIcon,
  TerminalIcon,
} from "lucide-react"

import { CopyButton } from "@/components/copy-button"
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
  type GeoInfo,
  type RuntimeInfo,
  type RuntimeStatus,
} from "@/components/nodes/node-api"
import { NodeConfigView } from "@/components/nodes/node-config"
import { NodeLogs } from "@/components/nodes/node-logs"
import { NodeSheet } from "@/components/nodes/node-sheet"
import { Notice } from "@/components/nodes/notice"
import { Page, PageHeader } from "@/components/page"
import { StatusBadge } from "@/components/status-badge"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import { expiryLabel, formatDate, formatDateTime, formatNodePrice, formatRelative, formatSpeed } from "@/lib/format"
import { protocolLabel, useLines, type Line } from "@/lib/lines"
import { cn } from "@/lib/utils"
import type { Node } from "@/lib/types"
import { useCrumb } from "@/routes/root-layout"

const POLL_MS = 10_000
type Tab = "overview" | "logs" | "config"

export default function NodeDetailPage() {
  const { nodeId } = useParams({ from: "/panel/nodes/$nodeId" })
  const navigate = useNavigate()
  const onAuthError = useAuthErrorHandler()
  const { lines, loading: linesLoading, reload: reloadLines } = useLines()
  const [node, setNode] = React.useState<Node | null>(null)
  const [loadError, setLoadError] = React.useState<string | null>(null)
  const [notFound, setNotFound] = React.useState(false)
  const [tab, setTab] = React.useState<Tab>("overview")
  const [editing, setEditing] = React.useState(false)
  const [installing, setInstalling] = React.useState(false)
  const [runtime, setRuntime] = React.useState<RuntimeInfo | null>(null)
  const [status, setStatus] = React.useState<RuntimeStatus | null>(null)
  const [rtTick, setRtTick] = React.useState(0)

  const load = React.useCallback(
    async (silent = false) => {
      try {
        setNode(await api.get<Node>(`/nodes/${nodeId}`))
        setLoadError(null)
        setNotFound(false)
      } catch (e) {
        if (onAuthError(e) || silent) return
        const m = e instanceof Error ? e.message : "加载失败"
        if (/not found/i.test(m)) setNotFound(true)
        else setLoadError(m)
      }
    },
    [nodeId, onAuthError]
  )

  React.useEffect(() => {
    setNode(null)
    load()
    const t = setInterval(() => load(true), POLL_MS)
    return () => clearInterval(t)
  }, [load])

  const online = !!node?.online
  // 运行信息：上线、下线、手动操作后重新取
  React.useEffect(() => {
    if (!online) {
      setRuntime(null)
      setStatus(null)
      return
    }
    let alive = true
    api
      .get<RuntimeInfo>(`/nodes/${nodeId}/runtime`)
      .then((r) => alive && setRuntime(r))
      .catch(() => {})
    api
      .get<RuntimeStatus>(`/nodes/${nodeId}/runtime/status`)
      .then((s) => alive && setStatus(s))
      .catch(() => alive && setStatus(null))
    return () => {
      alive = false
    }
  }, [nodeId, online, rtTick])

  useCrumb(node?.name)
  const metrics = useNodeMetrics(online).get(nodeId)
  const latest = useLatestRelease()
  const actions = useNodeActions(async () => {
    await load(true)
    // 下发是异步的，稍等再看结果
    setTimeout(() => setRtTick((t) => t + 1), 1500)
  })

  if (notFound) {
    return (
      <Page>
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <ServerOffIcon />
            </EmptyMedia>
            <EmptyTitle>没有这个节点</EmptyTitle>
            <EmptyDescription>它可能已经被删除了。</EmptyDescription>
          </EmptyHeader>
          <EmptyContent>
            <Button variant="outline" nativeButton={false} render={<Link to="/panel/nodes" />}>
              <ArrowLeftIcon data-icon="inline-start" />
              返回节点列表
            </Button>
          </EmptyContent>
        </Empty>
      </Page>
    )
  }
  if (loadError && !node) {
    return (
      <Page>
        <LoadError message={loadError} onRetry={() => load()} />
      </Page>
    )
  }
  if (!node) {
    return (
      <Page>
        <div className="flex flex-col gap-2">
          <Skeleton className="h-8 w-48" />
          <Skeleton className="h-4 w-72" />
        </div>
        <div className="grid gap-4 lg:grid-cols-2">
          <Skeleton className="h-56" />
          <Skeleton className="h-56" />
        </div>
      </Page>
    )
  }

  const state = nodeState(node)
  const canApply = node.online && !node.disabled
  const ownLines = lines.filter((l) => l.inbound.node_id === node.id)
  const incoming = lines.filter((l) => l.inbound.relay_to === node.id && l.inbound.node_id !== node.id)

  return (
    <Page>
      <PageHeader
        title={node.name}
        description={
          <span className="flex flex-wrap items-center gap-x-3 gap-y-1">
            <StatusBadge tone={state.tone}>{state.text}</StatusBadge>
            {node.address ? <span className="font-mono">{node.address}</span> : null}
            {node.remark ? <span>{node.remark}</span> : null}
          </span>
        }
        actions={
          <>
            <Button variant="outline" onClick={() => setEditing(true)}>
              <PencilIcon data-icon="inline-start" />
              编辑
            </Button>
            <Button
              variant="outline"
              disabled={!canApply}
              title={canApply ? undefined : node.disabled ? "节点已停用，不下发配置" : "节点离线"}
              onClick={() => actions.reapply(node)}
            >
              <RefreshCwIcon data-icon="inline-start" />
              重新下发配置
            </Button>
            <NodeMenu
              node={node}
              version={runtime?.node_version}
              actions={actions}
              lines={linesLoading ? null : lines}
              showEdit={false}
              showReapply={false}
              onEdit={() => setEditing(true)}
              onInstall={() => setInstalling(true)}
              onDeleted={() => navigate({ to: "/panel/nodes" })}
              trigger={<Button variant="outline" size="icon" aria-label={`${node.name} 的更多操作`} />}
            />
          </>
        }
      />

      <Tabs value={tab} onValueChange={(v) => setTab(v as Tab)} className="gap-4">
        <TabsList variant="line" className="w-full justify-start border-b">
          <TabsTrigger value="overview" className="flex-none">
            概览
          </TabsTrigger>
          <TabsTrigger value="logs" className="flex-none">
            日志
          </TabsTrigger>
          <TabsTrigger value="config" className="flex-none">
            配置
          </TabsTrigger>
        </TabsList>

        <TabsContent value="overview" className="flex flex-col gap-4">
          <Notices node={node} runtime={runtime} onInstall={() => setInstalling(true)} onEnable={() => actions.setDisabled(node, false)} />

          <div className="grid gap-4 lg:grid-cols-2">
            <Card>
              <CardHeader>
                <CardTitle>运行状态</CardTitle>
                <CardDescription>节点程序通过长连接上报</CardDescription>
              </CardHeader>
              <CardContent>
                {!node.online ? (
                  <p className="text-sm text-muted-foreground">节点离线，没有运行信息。</p>
                ) : !runtime ? (
                  <div className="flex flex-col gap-2">
                    {Array.from({ length: 4 }, (_, i) => (
                      <Skeleton key={i} className="h-5 w-full" />
                    ))}
                  </div>
                ) : (
                  <div className="flex flex-col gap-4">
                    <Facts>
                      <Fact label="节点程序">
                        <span className="font-mono">{runtime.node_version ?? "—"}</span>
                        <VersionHint version={runtime.node_version} latest={latest} onUpdate={() => actions.update(node, runtime.node_version)} />
                      </Fact>
                      <Fact label="实时">
                        {metrics ? (
                          <span className="inline-flex flex-wrap items-center gap-x-3 tabular-nums">
                            <span className="inline-flex items-center gap-0.5">
                              <ArrowUpIcon className="size-3.5 text-muted-foreground" aria-hidden />
                              <span className="sr-only">上行</span>
                              {formatSpeed(metrics.upload_speed)}
                            </span>
                            <span className="inline-flex items-center gap-0.5">
                              <ArrowDownIcon className="size-3.5 text-muted-foreground" aria-hidden />
                              <span className="sr-only">下行</span>
                              {formatSpeed(metrics.download_speed)}
                            </span>
                            <span>{metrics.connections} 个连接</span>
                          </span>
                        ) : (
                          <span className="text-muted-foreground">采样中…</span>
                        )}
                      </Fact>
                      {status ? (
                        <Fact label="进程启动">
                          <span title={formatDateTime(new Date(status.started_at))}>{formatRelative(new Date(status.started_at))}</span>
                        </Fact>
                      ) : null}
                      <Fact label="连上面板">
                        <span title={formatDateTime(runtime.connected_at)}>{formatRelative(runtime.connected_at)}</span>
                        {runtime.peer ? <span className="text-muted-foreground"> · 来自 <span className="font-mono">{runtime.peer}</span></span> : null}
                      </Fact>
                      <Fact label="主机">
                        {runtime.hostname || "—"}
                        {runtime.target ? <span className="font-mono text-xs text-muted-foreground"> · {runtime.target}</span> : null}
                      </Fact>
                      <Fact label="配置">
                        {runtime.revision ? `第 ${runtime.revision} 版` : "还没下发"}
                        {runtime.applied_at ? (
                          <span className="text-muted-foreground" title={formatDateTime(runtime.applied_at)}>
                            {" "}
                            · {formatRelative(runtime.applied_at)}生效
                          </span>
                        ) : null}
                      </Fact>
                    </Facts>
                    {status?.listeners.length ? (
                      <div className="flex flex-col gap-2">
                        <p className="text-sm font-medium">监听端口</p>
                        <ul className="flex flex-wrap gap-1.5" aria-label="监听端口">
                          {status.listeners.map((l) => (
                            <li key={l.tag}>
                              <Badge variant="outline" className="font-normal tabular-nums" title={l.tag}>
                                <span className="font-mono">{l.port}</span>
                                <span className="text-muted-foreground">{l.connections} 连接</span>
                              </Badge>
                            </li>
                          ))}
                        </ul>
                      </div>
                    ) : null}
                  </div>
                )}
              </CardContent>
            </Card>

            <MachineCard node={node} />
          </div>

          <LinesCard node={node} own={ownLines} incoming={incoming} loading={linesLoading} />
        </TabsContent>

        <TabsContent value="logs">
          <NodeLogs node={node} />
        </TabsContent>

        <TabsContent value="config">
          <NodeConfigView node={node} />
        </TabsContent>
      </Tabs>

      <NodeSheet
        state={editing ? { node } : null}
        onOpenChange={(open) => !open && setEditing(false)}
        onSaved={async () => {
          setEditing(false)
          await Promise.all([load(true), reloadLines()])
        }}
      />
      <InstallDialog
        node={installing ? node : null}
        onOpenChange={(open) => {
          if (!open) {
            setInstalling(false)
            load(true)
          }
        }}
      />
    </Page>
  )
}

/** 停用、没接入、离线、下发出错、配置警告：放在概览最上面，告诉管理员下一步做什么。 */
function Notices({
  node,
  runtime,
  onInstall,
  onEnable,
}: {
  node: Node
  runtime: RuntimeInfo | null
  onInstall: () => void
  onEnable: () => void
}) {
  const items: React.ReactNode[] = []
  if (node.disabled) {
    items.push(
      <Notice
        key="disabled"
        title="节点已停用"
        action={
          <Button variant="outline" size="sm" onClick={onEnable}>
            <PowerIcon data-icon="inline-start" />
            启用
          </Button>
        }
      >
        面板不给它下发配置，用户订阅里也没有它的线路。
      </Notice>
    )
  } else if (!node.online) {
    const fresh = !node.address
    items.push(
      <Notice
        key="offline"
        tone={fresh ? "info" : "warning"}
        title={fresh ? "节点还没接入" : "节点离线"}
        action={
          <Button variant="outline" size="sm" onClick={onInstall}>
            <TerminalIcon data-icon="inline-start" />
            安装命令
          </Button>
        }
      >
        {fresh
          ? "在机器上运行安装命令，节点程序装好后会自动连上面板。"
          : "面板和这台机器之间没有连接。确认机器在运行、能访问面板；需要重装时用安装命令。"}
      </Notice>
    )
  }
  if (runtime?.last_error) {
    items.push(
      <Notice key="error" tone="destructive" title="最近一次下发配置失败">
        <span className="font-mono text-xs break-all">{runtime.last_error}</span>
      </Notice>
    )
  }
  if (runtime?.warnings?.length) {
    items.push(
      <Notice key="warnings" tone="warning" title={`${runtime.warnings.length} 条配置警告`}>
        <ul className="list-disc space-y-0.5 pl-4">
          {runtime.warnings.map((w, i) => (
            <li key={i}>{w}</li>
          ))}
        </ul>
      </Notice>
    )
  }
  return items.length ? <div className="flex flex-col gap-2">{items}</div> : null
}

/** 本机版本和 GitHub 最新发布：只有同一系列里更新的版本才提示可更新。 */
function VersionHint({ version, latest, onUpdate }: { version: string | undefined; latest: string | null; onUpdate: () => void }) {
  if (!latest) return null
  const rel = compareVersions(version, latest)
  if (rel === "same") return <span className="text-muted-foreground"> · 已是最新</span>
  if (rel === "upgrade")
    return (
      <span className="text-muted-foreground">
        {" "}
        · 可更新到 <span className="font-mono">{latest}</span>{" "}
        <Button variant="link" size="sm" className="h-auto p-0" onClick={onUpdate}>
          更新
        </Button>
      </span>
    )
  if (rel === "other-line")
    return (
      <span className="text-muted-foreground" title="GitHub 上的最新发布和本机跨了大版本，多半是旧版程序，不用更新">
        {" "}
        · 最新发布 <span className="font-mono">{latest}</span> 不是这一代
      </span>
    )
  return null
}

function MachineCard({ node }: { node: Node }) {
  const [geo, setGeo] = React.useState<GeoInfo | null>(null)
  React.useEffect(() => {
    setGeo(null)
    if (!node.address) return
    let alive = true
    // GeoIP 库没下载时接口会报错，静默跳过
    api
      .get<GeoInfo>(`/system/geoip/lookup?host=${encodeURIComponent(node.address)}`)
      .then((g) => alive && setGeo(g))
      .catch(() => {})
    return () => {
      alive = false
    }
  }, [node.address])

  const exp = expiryLabel(node.expire_at, "未设置")
  const price = formatNodePrice(node)
  const place = geo ? [geo.country_name, geo.city, geo.asn ? `AS${geo.asn} ${geo.asn_org}` : ""].filter(Boolean).join(" · ") : ""

  return (
    <Card>
      <CardHeader>
        <CardTitle>机器</CardTitle>
        <CardDescription>地址、账单和入口设置</CardDescription>
      </CardHeader>
      <CardContent>
        <Facts>
          <Fact label="公网地址">
            {node.address ? (
              <span className="inline-flex items-center gap-1">
                <span className="font-mono break-all">{node.address}</span>
                <CopyButton value={node.address} label="复制公网地址" size="icon-xs" />
              </span>
            ) : (
              <span className="text-muted-foreground">接入后自动填入</span>
            )}
            {place ? <div className="text-xs text-muted-foreground">{place}</div> : null}
          </Fact>
          <Fact label="TLS 入口端口">
            <span className="tabular-nums">{node.https_port || 443}</span>
            {node.https_port ? null : <span className="text-muted-foreground">（默认）</span>}
          </Fact>
          <Fact label="到期">
            {node.expire_at ? (
              <>
                {formatDate(node.expire_at)} <span className={cn(toneText[exp.tone])}>· {exp.text}</span>
              </>
            ) : (
              <span className="text-muted-foreground">未设置</span>
            )}
          </Fact>
          <Fact label="价格">{price ? <span className="tabular-nums">{price}</span> : <span className="text-muted-foreground">未记录</span>}</Fact>
          <Fact label="服务商">
            {node.panel_url ? (
              <a
                href={node.panel_url}
                target="_blank"
                rel="noopener noreferrer"
                className="inline-flex items-center gap-1 underline-offset-4 hover:underline"
              >
                {providerHost(node.panel_url)}
                <ExternalLinkIcon className="size-3.5 text-muted-foreground" aria-hidden />
                <span className="sr-only">（新窗口打开控制台）</span>
              </a>
            ) : (
              <span className="text-muted-foreground">未填</span>
            )}
          </Fact>
          {node.panel_domain ? (
            <Fact label="面板域名">
              <span className="font-mono text-xs break-all">{node.panel_domain.split(/[,\n]/).map((s) => s.trim()).filter(Boolean).join("、")}</span>
            </Fact>
          ) : null}
          {node.extra_proxies ? (
            <Fact label="其他反代">
              <span className="font-mono text-xs break-all whitespace-pre-line">{node.extra_proxies}</span>
            </Fact>
          ) : null}
          {node.acme_email ? <Fact label="证书邮箱">{node.acme_email}</Fact> : null}
          <Fact label="节点 ID">
            <span className="inline-flex items-center gap-1">
              <span className="font-mono text-xs">{node.id}</span>
              <CopyButton value={node.id} label="复制节点 ID" size="icon-xs" />
            </span>
          </Fact>
        </Facts>
      </CardContent>
    </Card>
  )
}

function LinesCard({ node, own, incoming, loading }: { node: Node; own: Line[]; incoming: Line[]; loading: boolean }) {
  return (
    <Card>
      <CardHeader>
        <CardTitle>线路</CardTitle>
        <CardDescription>这台节点上的入站。增删改在入站页。</CardDescription>
        <CardAction>
          <Button variant="outline" size="sm" nativeButton={false} render={<Link to="/panel/inbounds" search={{ node: node.id }} />}>
            管理入站
          </Button>
        </CardAction>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        {loading ? (
          <Skeleton className="h-24 w-full" />
        ) : own.length === 0 ? (
          <p className="text-sm text-muted-foreground">这台节点上还没有线路。</p>
        ) : (
          <div className="overflow-hidden rounded-lg border">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>线路</TableHead>
                  <TableHead>协议</TableHead>
                  <TableHead className="hidden sm:table-cell">接入地址</TableHead>
                  <TableHead className="text-right">用户</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {own.map((l) => (
                  <TableRow key={l.id}>
                    <TableCell>
                      <div className="font-medium">{l.label}</div>
                      {l.relay ? (
                        <div className="text-xs text-muted-foreground">
                          中转到{" "}
                          <Link to="/panel/nodes/$nodeId" params={{ nodeId: l.relay.id }} className="underline-offset-4 hover:underline">
                            {l.relay.name}
                          </Link>
                        </div>
                      ) : null}
                    </TableCell>
                    <TableCell className="whitespace-nowrap">
                      {protocolLabel(l.inbound)}
                      {l.inbound.traffic_rate !== 1 ? <span className="text-muted-foreground"> · {l.inbound.traffic_rate}×</span> : null}
                    </TableCell>
                    <TableCell className="hidden max-w-64 sm:table-cell">
                      {l.hosts.length ? (
                        <span className="block truncate font-mono text-xs" title={l.hosts.map((h) => h.address).join("\n")}>
                          {l.hosts[0]?.address}
                          {l.hosts.length > 1 ? <span className="font-sans text-muted-foreground"> 等 {l.hosts.length} 个</span> : null}
                        </span>
                      ) : (
                        <span className="text-muted-foreground">没有（订阅里不会出现）</span>
                      )}
                    </TableCell>
                    <TableCell className="text-right tabular-nums">{l.users}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </div>
        )}
        {incoming.length ? (
          <div className="flex flex-col gap-1.5 text-sm">
            <p className="font-medium">从其他节点中转进来</p>
            <ul className="flex flex-col gap-1 text-muted-foreground">
              {incoming.map((l) => (
                <li key={l.id}>
                  {l.node ? (
                    <Link to="/panel/nodes/$nodeId" params={{ nodeId: l.node.id }} className="text-foreground underline-offset-4 hover:underline">
                      {l.node.name}
                    </Link>
                  ) : (
                    "?"
                  )}{" "}
                  的「{l.label}」→ {node.name}
                </li>
              ))}
            </ul>
            <p className="text-xs text-muted-foreground">有中转指向这台节点时不能删除它。</p>
          </div>
        ) : null}
      </CardContent>
    </Card>
  )
}

function Facts({ children }: { children: React.ReactNode }) {
  return <dl className="grid grid-cols-[6rem_1fr] gap-x-4 gap-y-2.5 text-sm">{children}</dl>
}

function Fact({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <>
      <dt className="text-muted-foreground">{label}</dt>
      <dd className="min-w-0">{children}</dd>
    </>
  )
}
