import * as React from "react"
import { Link, useNavigate, useSearch } from "@tanstack/react-router"
import { ArrowRightIcon, MoreHorizontalIcon, NetworkIcon, PencilIcon, PlusIcon, SearchIcon, ServerIcon, Trash2Icon, UsersRoundIcon, WaypointsIcon } from "lucide-react"
import { toast } from "sonner"

import { useConfirm } from "@/components/confirm"
import { type SheetState, InboundSheet } from "@/components/inbounds/inbound-sheet"
import {
  explainError,
  formatRate,
  groupsWith,
  type InboundsData,
  limitSummary,
  relayProblem,
  relayReceiver,
  relaysBrokenWithout,
  type Section,
  subName,
} from "@/components/inbounds/model"
import { LoadError } from "@/components/load-error"
import { Page, PageHeader, TableFrame, Toolbar } from "@/components/page"
import { StatusBadge } from "@/components/status-badge"
import { Badge, badgeVariants } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty"
import { InputGroup, InputGroupAddon, InputGroupInput } from "@/components/ui/input-group"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Skeleton } from "@/components/ui/skeleton"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import { hostSubName } from "@/lib/format"
import { buildLines, type Line, protocolLabel } from "@/lib/lines"
import type { HostsResponse, InboundsResponse, Node, NodesResponse, RelayTargetsResponse, UserGroupsResponse } from "@/lib/types"
import { cn } from "@/lib/utils"

const COLS = 6

export default function InboundsPage() {
  const onAuthError = useAuthErrorHandler()
  const confirm = useConfirm()
  const [data, setData] = React.useState<InboundsData | null>(null)
  const [loadError, setLoadError] = React.useState<string | null>(null)
  const [q, setQ] = React.useState("")
  // 从节点详情页链过来时可以带 ?node=<id>
  const search = useSearch({ from: "/panel/inbounds" })
  const navigate = useNavigate({ from: "/panel/inbounds" })
  const nodeFilter = search.node ?? "all"
  const setNodeFilter = (node: string) => navigate({ search: node === "all" ? {} : { node }, replace: true })
  const [sheet, setSheet] = React.useState<SheetState | null>(null)
  const [sheetOpen, setSheetOpen] = React.useState(false)

  const load = React.useCallback(async () => {
    try {
      const [ib, n, h, rt, g] = await Promise.all([
        api.get<InboundsResponse>("/inbounds"),
        api.get<NodesResponse>("/nodes"),
        api.get<HostsResponse>("/hosts"),
        api.get<RelayTargetsResponse>("/inbounds/relay-targets"),
        api.get<UserGroupsResponse>("/user-groups"),
      ])
      setData({
        inbounds: ib.inbounds,
        userCounts: ib.user_counts ?? {},
        nodes: n.nodes,
        hosts: h.hosts,
        relayTargets: rt.nodes,
        groups: g.user_groups,
      })
      setLoadError(null)
    } catch (e) {
      if (!onAuthError(e)) setLoadError(e instanceof Error ? e.message : "加载失败")
    }
  }, [onAuthError])

  React.useEffect(() => {
    load()
  }, [load])

  const lines = React.useMemo(() => (data ? buildLines(data.inbounds, data.nodes, data.hosts, data.userCounts) : []), [data])
  const byId = React.useMemo(() => new Map(lines.map((l) => [l.id, l])), [lines])
  const labelOf = React.useCallback((id: string) => byId.get(id)?.label ?? "未知线路", [byId])

  // 落地：被多少条中转指向，以及负责接收的入站
  const landing = React.useMemo(() => {
    const count = new Map<string, number>()
    for (const ib of data?.inbounds ?? []) if (ib.relay_to) count.set(ib.relay_to, (count.get(ib.relay_to) ?? 0) + 1)
    const receivers = new Map<string, number>()
    for (const [nodeId, n] of count) {
      const r = relayReceiver(data?.inbounds ?? [], nodeId)
      if (r) receivers.set(r.id, n)
    }
    return { count, receivers }
  }, [data])

  const sortedNodes = React.useMemo(
    () => [...(data?.nodes ?? [])].sort((a, b) => Number(a.disabled) - Number(b.disabled) || a.name.localeCompare(b.name, "zh")),
    [data]
  )

  const needle = q.trim().toLowerCase()
  const filtered = lines.filter(
    (l) =>
      (nodeFilter === "all" || l.inbound.node_id === nodeFilter) &&
      (!needle ||
        [l.label, l.node?.name, l.relay?.name, protocolLabel(l.inbound), l.inbound.tag, ...l.hosts.flatMap((h) => [hostSubName(h), h.address, h.sni])].some(
          (s) => s?.toLowerCase().includes(needle)
        ))
  )
  const groups = sortedNodes
    .map((node) => ({ node, lines: filtered.filter((l) => l.inbound.node_id === node.id) }))
    .filter((g) => g.lines.length)
  // 节点被删了但入站还在（理论上外键不允许），也别丢
  const orphans = filtered.filter((l) => !l.node)
  const filterNode = nodeFilter === "all" ? undefined : data?.nodes.find((n) => n.id === nodeFilter)

  function openSheet(s: SheetState) {
    setSheet(s)
    setSheetOpen(true)
  }
  const openNew = (nodeId?: string) => openSheet({ inbound: null, nodeId: nodeId ?? filterNode?.id })
  const openEdit = (l: Line, section?: Section) => openSheet({ inbound: l.inbound, section })

  function remove(l: Line) {
    if (!data) return
    const nodeName = l.node?.name ?? "这个节点"
    const broken = relaysBrokenWithout(l.inbound, data.inbounds)
    if (broken.length) {
      toast.error(`不能删除「${l.label}」`, {
        description: `它是 ${nodeName} 接收中转的入口，${broken.map((b) => `「${labelOf(b.id)}」`).join("、")}经它落地。先把这些线路改成直连或换个落地，或者在 ${nodeName} 上再加一个 Shadowsocks 入站。`,
      })
      return
    }
    const inGroups = groupsWith(data.groups, l.id)
    const parts = [
      l.users ? `${l.users} 个用户会失去这条线路` : "现在没有用户能用这条线路",
      l.hosts.length ? `它的 ${l.hosts.length} 个接入地址会一起删除` : null,
      inGroups.length ? `也会从用户组${inGroups.map((g) => `「${g.name}」`).join("")}里去掉` : null,
    ].filter(Boolean)
    const nameOfTag = (t: string) => {
      const ib = data.inbounds.find((i) => i.tag === t)
      return ib ? labelOf(ib.id) : t
    }
    confirm({
      title: `删除「${l.label}」？`,
      description: `${parts.join("，")}。删除后不能恢复。`,
      confirmText: "删除入站",
      destructive: true,
      onConfirm: async () => {
        try {
          await api.del(`/inbounds/${l.id}`)
        } catch (e) {
          if (onAuthError(e)) return
          throw new Error(explainError(e, nameOfTag).text)
        }
        toast.success(`已删除「${l.label}」`)
        await load()
      },
    })
  }

  const noNodes = data !== null && data.nodes.length === 0

  return (
    <Page>
      <PageHeader
        title="入站"
        description="每个入站是用户订阅里的一条线路：AnyTLS 走节点的 TLS 入口，Shadowsocks 2022 单独监听端口。"
        actions={
          data && !noNodes ? (
            <Button onClick={() => openNew()}>
              <PlusIcon data-icon="inline-start" />
              添加入站
            </Button>
          ) : null
        }
      />

      {loadError && data === null ? (
        <LoadError message={loadError} onRetry={load} />
      ) : data === null ? (
        <TableFrame>
          <div className="flex flex-col gap-3 p-4">
            {Array.from({ length: 6 }, (_, i) => (
              <Skeleton key={i} className="h-8 w-full" />
            ))}
          </div>
        </TableFrame>
      ) : noNodes ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <ServerIcon />
            </EmptyMedia>
            <EmptyTitle>还没有节点</EmptyTitle>
            <EmptyDescription>入站要建在节点上，先添加一台节点。</EmptyDescription>
          </EmptyHeader>
          <EmptyContent>
            <Button render={<Link to="/panel/nodes" />}>去添加节点</Button>
          </EmptyContent>
        </Empty>
      ) : lines.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <NetworkIcon />
            </EmptyMedia>
            <EmptyTitle>还没有入站</EmptyTitle>
            <EmptyDescription>选一台节点和协议，再填客户端连接的地址，用户的订阅里就会多一条线路。</EmptyDescription>
          </EmptyHeader>
          <EmptyContent>
            <Button onClick={() => openNew()}>
              <PlusIcon data-icon="inline-start" />
              添加入站
            </Button>
          </EmptyContent>
        </Empty>
      ) : (
        <>
          <Toolbar>
            <InputGroup className="w-full sm:w-72">
              <InputGroupAddon>
                <SearchIcon />
              </InputGroupAddon>
              <InputGroupInput
                type="search"
                value={q}
                onChange={(e) => setQ(e.target.value)}
                placeholder="搜索订阅名、地址、节点"
                aria-label="搜索入站"
                autoComplete="off"
                spellCheck={false}
              />
            </InputGroup>
            <NodeFilter nodes={sortedNodes} value={nodeFilter} onChange={setNodeFilter} />
            <span className="ml-auto text-sm text-muted-foreground tabular-nums" aria-live="polite">
              {filtered.length === lines.length ? `共 ${lines.length} 条` : `${filtered.length} / ${lines.length} 条`}
            </span>
          </Toolbar>

          {filtered.length === 0 ? (
            <Empty className="border">
              <EmptyHeader>
                <EmptyMedia variant="icon">{filterNode && !needle ? <NetworkIcon /> : <SearchIcon />}</EmptyMedia>
                <EmptyTitle>{filterNode && !needle ? `${filterNode.name} 上还没有入站` : "没有匹配的入站"}</EmptyTitle>
                <EmptyDescription>{filterNode && !needle ? "在这台节点上添加第一条线路。" : "换个关键词，或者清除筛选。"}</EmptyDescription>
              </EmptyHeader>
              <EmptyContent className="flex-row justify-center">
                {filterNode && !needle ? (
                  <Button onClick={() => openNew(filterNode.id)}>
                    <PlusIcon data-icon="inline-start" />
                    在 {filterNode.name} 上添加
                  </Button>
                ) : (
                  <Button
                    variant="outline"
                    onClick={() => {
                      setQ("")
                      setNodeFilter("all")
                    }}
                  >
                    清除筛选
                  </Button>
                )}
              </EmptyContent>
            </Empty>
          ) : (
            <TableFrame>
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>线路</TableHead>
                    <TableHead>协议</TableHead>
                    <TableHead className="hidden sm:table-cell">路由</TableHead>
                    <TableHead className="hidden lg:table-cell">计费与限速</TableHead>
                    <TableHead className="text-right">用户</TableHead>
                    <TableHead className="w-12">
                      <span className="sr-only">操作</span>
                    </TableHead>
                  </TableRow>
                </TableHeader>
                {groups.map(({ node, lines: rows }) => (
                  <TableBody key={node.id}>
                    <NodeHeaderRow node={node} landingCount={landing.count.get(node.id) ?? 0} onAdd={() => openNew(node.id)} />
                    {rows.map((l) => (
                      <LineRow
                        key={l.id}
                        line={l}
                        data={data}
                        receives={landing.receivers.get(l.id) ?? 0}
                        onEdit={(s) => openEdit(l, s)}
                        onRemove={() => remove(l)}
                      />
                    ))}
                  </TableBody>
                ))}
                {orphans.length ? (
                  <TableBody>
                    {orphans.map((l) => (
                      <LineRow key={l.id} line={l} data={data} receives={0} onEdit={(s) => openEdit(l, s)} onRemove={() => remove(l)} />
                    ))}
                  </TableBody>
                ) : null}
              </Table>
            </TableFrame>
          )}
        </>
      )}

      {data ? (
        <InboundSheet
          open={sheetOpen}
          state={sheet}
          data={data}
          labelOf={labelOf}
          onOpenChange={setSheetOpen}
          onClosed={() => setSheet(null)}
          onSaved={async (done) => {
            await load()
            if (done) setSheetOpen(false)
          }}
        />
      ) : null}
    </Page>
  )
}

function NodeFilter({ nodes, value, onChange }: { nodes: Node[]; value: string; onChange: (v: string) => void }) {
  const items = [{ label: "全部节点", value: "all" }, ...nodes.map((n) => ({ label: n.disabled ? `${n.name}（已停用）` : n.name, value: n.id }))]
  return (
    <Select items={items} value={value} onValueChange={(v) => onChange((v as string | null) ?? "all")}>
      <SelectTrigger className="w-full sm:w-52" aria-label="按节点筛选">
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {items.map((i) => (
          <SelectItem key={i.value} value={i.value}>
            {i.label}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  )
}

/** 每个节点一组：组头写节点名、地址，落地节点注明接收几条中转。 */
function NodeHeaderRow({ node, landingCount, onAdd }: { node: Node; landingCount: number; onAdd: () => void }) {
  return (
    <TableRow className="border-t bg-muted/40 hover:bg-muted/40">
      <TableHead scope="rowgroup" colSpan={COLS} className="h-9">
        <div className="flex min-w-0 items-center gap-2">
          <Link
            to="/panel/nodes/$nodeId"
            params={{ nodeId: node.id }}
            className="truncate font-medium underline-offset-4 hover:underline focus-visible:underline focus-visible:outline-none"
          >
            {node.name}
          </Link>
          {node.disabled ? <StatusBadge tone="muted">已停用</StatusBadge> : null}
          {node.address ? <span className="hidden truncate font-mono text-xs font-normal text-muted-foreground sm:inline">{node.address}</span> : null}
          {landingCount ? (
            <span className="inline-flex shrink-0 items-center gap-1 text-xs font-normal text-muted-foreground">
              <WaypointsIcon className="size-3.5" aria-hidden />
              落地，接收 {landingCount} 条中转
            </span>
          ) : null}
          <Button variant="ghost" size="xs" className="ml-auto font-normal" aria-label={`在 ${node.name} 上添加入站`} onClick={onAdd}>
            <PlusIcon data-icon="inline-start" />
            添加
          </Button>
        </div>
      </TableHead>
    </TableRow>
  )
}

function LineRow({
  line: l,
  data,
  receives,
  onEdit,
  onRemove,
}: {
  line: Line
  data: InboundsData
  receives: number
  onEdit: (section?: Section) => void
  onRemove: () => void
}) {
  const ib = l.inbound
  const first = l.hosts[0]
  const problem = relayProblem(ib, data.nodes, data.inbounds)
  const limits = limitSummary(ib)

  return (
    <TableRow>
      <TableCell className="max-w-72">
        <div className="flex min-w-0 items-center gap-1.5">
          <button
            type="button"
            className="truncate text-left font-medium underline-offset-4 hover:underline focus-visible:underline focus-visible:outline-none"
            onClick={() => onEdit()}
          >
            {l.label}
          </button>
          {l.hosts.length > 1 ? (
            <Tooltip>
              <TooltipTrigger
                render={
                  <button
                    type="button"
                    className={cn(badgeVariants({ variant: "secondary" }), "cursor-pointer tabular-nums")}
                    onClick={() => onEdit("hosts")}
                  />
                }
              >
                +{l.hosts.length - 1}
                <span className="sr-only"> 个接入地址，查看全部</span>
              </TooltipTrigger>
              <TooltipContent className="flex-col items-start">
                {l.hosts.slice(1).map((h) => (
                  <span key={h.id}>{subName(h, 1, ib.tag)}</span>
                ))}
              </TooltipContent>
            </Tooltip>
          ) : null}
        </div>
        {first ? (
          <div className="truncate font-mono text-xs text-muted-foreground">
            {first.address}:{first.port}
          </div>
        ) : (
          <StatusBadge tone="warning" className="text-xs" title="没有接入地址的线路不会出现在订阅里">
            没有接入地址
          </StatusBadge>
        )}
      </TableCell>
      <TableCell>
        <span className="font-mono text-xs" title={ib.method || undefined}>
          {protocolLabel(ib)}
        </span>
      </TableCell>
      <TableCell className="hidden sm:table-cell">
        {ib.relay_to ? (
          problem ? (
            <StatusBadge tone="destructive" title={problem}>
              中转到 {l.relay?.name ?? "已删除的节点"}，不通
            </StatusBadge>
          ) : (
            <span className="inline-flex items-center gap-1">
              <ArrowRightIcon className="size-3.5 text-muted-foreground" aria-hidden />
              <span className="sr-only">中转到</span>
              {l.relay?.name}
            </span>
          )
        ) : (
          <span className="text-muted-foreground">直连</span>
        )}
        {receives ? <div className="text-xs text-muted-foreground">接收 {receives} 条中转</div> : null}
      </TableCell>
      <TableCell className="hidden lg:table-cell">
        {ib.traffic_rate !== 1 || limits.length ? (
          <div className="flex flex-wrap items-center gap-1.5">
            {ib.traffic_rate !== 1 ? (
              <Badge variant="secondary" className="tabular-nums" title="计费倍率">
                {formatRate(ib.traffic_rate)}
              </Badge>
            ) : null}
            {limits.map((s) => (
              <span key={s} className="text-xs text-muted-foreground">
                {s}
              </span>
            ))}
          </div>
        ) : (
          <>
            <span className="text-muted-foreground" aria-hidden>
              —
            </span>
            <span className="sr-only">不打折、不限速</span>
          </>
        )}
      </TableCell>
      <TableCell className="text-right tabular-nums">
        <button
          type="button"
          className={cn("underline-offset-4 hover:underline", !l.users && "text-muted-foreground")}
          title="管理可用用户"
          onClick={() => onEdit("access")}
        >
          {l.users} 人
        </button>
      </TableCell>
      <TableCell>
        <DropdownMenu>
          <DropdownMenuTrigger render={<Button variant="ghost" size="icon-sm" aria-label={`${l.label} 的更多操作`} />}>
            <MoreHorizontalIcon />
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="w-40">
            <DropdownMenuItem onClick={() => onEdit()}>
              <PencilIcon />
              编辑
            </DropdownMenuItem>
            <DropdownMenuItem onClick={() => onEdit("hosts")}>
              <NetworkIcon />
              接入地址
            </DropdownMenuItem>
            <DropdownMenuItem onClick={() => onEdit("access")}>
              <UsersRoundIcon />
              可用用户
            </DropdownMenuItem>
            <DropdownMenuSeparator />
            <DropdownMenuItem variant="destructive" onClick={onRemove}>
              <Trash2Icon />
              删除
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </TableCell>
    </TableRow>
  )
}
