import * as React from "react"
import { format, isToday, isValid, parseISO } from "date-fns"
import { RefreshCwIcon, ScrollTextIcon, XIcon } from "lucide-react"
import { toast } from "sonner"

import { CopyButton } from "@/components/copy-button"
import { LoadError } from "@/components/load-error"
import { Page, PageHeader, TableFrame, Toolbar } from "@/components/page"
import { StatusBadge, type Tone } from "@/components/status-badge"
import { Button } from "@/components/ui/button"
import { Combobox, ComboboxContent, ComboboxEmpty, ComboboxInput, ComboboxItem, ComboboxList } from "@/components/ui/combobox"
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import { useLines } from "@/lib/lines"
import { cn } from "@/lib/utils"

/** 后端 `Entry`（crates/panel/src/http/audit.rs）：节点上报的一次连接。 */
type Entry = {
  id: number
  node_id: string
  /** 用户名；旧节点上报的是 `用户名@…`，筛选按 `@` 前的部分 */
  username: string
  source_ip: string
  source_port: string
  /** tcp / udp */
  network: string
  /** 客户端请求的目标，host:port */
  destination: string
  /** 实际连接的 IP */
  remote_ip: string
  outcome: string
  protocol: string
  inbound_tag: string
  created_at: string
}

/** 后端只留 24 小时，所以最长就是 24 小时。 */
const RANGES = [
  { value: "1", label: "1 小时" },
  { value: "6", label: "6 小时" },
  { value: "24", label: "24 小时" },
]

/** 后端单次最多返回 500 条。 */
const PAGE = 500

// 面板写入的取值见 crates/panel/src/hub.rs（direct / block / failed / rejected）
const OUTCOME: Record<string, { label: string; tone: Tone; hint: string }> = {
  direct: { label: "已转发", tone: "success", hint: "正常连上目标" },
  failed: { label: "连接失败", tone: "warning", hint: "解析域名或连接目标失败" },
  rejected: { label: "已拒绝", tone: "warning", hint: "超出用户限制，被节点拒绝" },
  block: { label: "已拦截", tone: "destructive", hint: "目标是节点本机或内网地址，被节点拦下" },
}
const outcomeOf = (o: string) => OUTCOME[o] ?? { label: o || "—", tone: "muted" as Tone, hint: o ? `未知结果：${o}` : "没有上报结果" }

const userOf = (e: Entry) => e.username.split("@")[0] || e.username
const sourceOf = (e: Entry) => {
  if (!e.source_ip) return "—"
  const ip = e.source_ip.includes(":") ? `[${e.source_ip}]` : e.source_ip
  return e.source_port ? `${ip}:${e.source_port}` : e.source_ip
}

function time(v: string, withDate = false) {
  const d = parseISO(v)
  if (!isValid(d)) return "—"
  return format(d, withDate ? "yyyy-MM-dd HH:mm:ss" : isToday(d) ? "HH:mm:ss" : "MM-dd HH:mm:ss")
}

type Window = { since: string; until: string }

export default function AuditPage() {
  const onAuthError = useAuthErrorHandler()
  const { lines, nodes } = useLines()
  const [hours, setHours] = React.useState("1")
  const [username, setUsername] = React.useState<string | null>(null)
  const [nodeId, setNodeId] = React.useState<string | null>(null)
  const [refreshKey, setRefreshKey] = React.useState(0)

  const [entries, setEntries] = React.useState<Entry[] | null>(null)
  const [error, setError] = React.useState<string | null>(null)
  const [loading, setLoading] = React.useState(true)
  const [loadingMore, setLoadingMore] = React.useState(false)
  const [hasMore, setHasMore] = React.useState(false)
  const [win, setWin] = React.useState<Window | null>(null)
  const [users, setUsers] = React.useState<string[]>([])
  const [total, setTotal] = React.useState<number | null>(null)
  // 一次查询固定一个时间窗，翻页用 offset；新查询发出后，旧的结果一律丢掉
  const req = React.useRef(0)
  const fetched = React.useRef(0)

  const nodeName = React.useMemo(() => new Map(nodes.map((n) => [n.id, n.name])), [nodes])
  const lineName = React.useMemo(() => new Map(lines.map((l) => [`${l.inbound.node_id}\u0000${l.inbound.tag}`, l.label])), [lines])
  const nodeItems = React.useMemo(
    () => [{ label: "全部节点", value: null as string | null }, ...nodes.map((n) => ({ label: n.name, value: n.id as string | null }))],
    [nodes]
  )

  const fetchPage = React.useCallback(
    (w: Window, offset: number) => {
      const p = new URLSearchParams({ since: w.since, until: w.until, limit: String(PAGE), offset: String(offset) })
      if (username) p.set("username", username)
      if (nodeId) p.set("node_id", nodeId)
      return api.get<{ entries: Entry[] | null }>(`/audit/logs?${p}`).then((r) => r.entries ?? [])
    },
    [username, nodeId]
  )

  React.useEffect(() => {
    const until = new Date()
    const w = { since: new Date(until.getTime() - Number(hours) * 3600_000).toISOString(), until: until.toISOString() }
    const id = ++req.current
    setLoading(true)
    setLoadingMore(false)
    fetchPage(w, 0)
      .then((rows) => {
        if (id !== req.current) return
        setWin(w)
        setEntries(rows)
        fetched.current = rows.length
        setHasMore(rows.length === PAGE)
        setError(null)
      })
      .catch((e) => {
        if (id !== req.current || onAuthError(e)) return
        setEntries(null)
        setError(e instanceof Error ? e.message : "加载失败")
      })
      .finally(() => id === req.current && setLoading(false))
  }, [hours, fetchPage, refreshKey, onAuthError])

  // 筛选用的用户列表和总条数，进页面和点刷新时取
  React.useEffect(() => {
    api
      .get<{ users: string[] | null }>("/audit/users")
      .then((r) => setUsers(r.users ?? []))
      .catch((e) => onAuthError(e))
    api
      .get<{ count: number }>("/audit/count")
      .then((r) => setTotal(r.count))
      .catch((e) => onAuthError(e))
  }, [refreshKey, onAuthError])

  async function loadMore() {
    if (!win || !entries) return
    const id = req.current
    setLoadingMore(true)
    try {
      const rows = await fetchPage(win, fetched.current)
      if (id !== req.current) return
      fetched.current += rows.length
      // 翻页期间节点补报了更早的记录会让 offset 错位，按 id 去重
      const seen = new Set(entries.map((e) => e.id))
      setEntries([...entries, ...rows.filter((r) => !seen.has(r.id))])
      setHasMore(rows.length === PAGE)
    } catch (e) {
      if (!onAuthError(e)) toast.error(e instanceof Error ? e.message : "加载失败")
    } finally {
      if (id === req.current) setLoadingMore(false)
    }
  }

  const filtered = !!username || !!nodeId
  function clearFilters() {
    setUsername(null)
    setNodeId(null)
  }

  const nodeLabel = (id: string) => nodeName.get(id) ?? id
  const lineLabel = (e: Entry) => lineName.get(`${e.node_id}\u0000${e.inbound_tag}`) ?? e.inbound_tag

  const tsv = React.useMemo(() => {
    if (!entries?.length) return ""
    const head = ["时间", "用户", "来源", "目标", "网络", "实际 IP", "线路", "节点", "结果"]
    const rows = entries.map((e) =>
      [
        time(e.created_at, true),
        userOf(e),
        sourceOf(e),
        e.destination || "—",
        e.network.toUpperCase() || "—",
        e.remote_ip || "—",
        lineLabel(e) || "—",
        nodeLabel(e.node_id),
        outcomeOf(e.outcome).label,
      ].join("\t")
    )
    return [head.join("\t"), ...rows].join("\n")
  }, [entries, nodeName, lineName]) // lineLabel / nodeLabel 只依赖这两张表

  return (
    <Page className="md:h-[calc(100svh-3.5rem)] md:min-h-[32rem] md:flex-none">
      <PageHeader
        title="访问记录"
        description={
          <>
            节点上报的每次用户连接，只保留最近 24 小时
            {total !== null ? <span className="tabular-nums">（现有 {total.toLocaleString("zh-CN")} 条）</span> : null}。
          </>
        }
        actions={
          <>
            {tsv ? (
              <CopyButton value={tsv} variant="outline" size="default">
                复制结果
              </CopyButton>
            ) : null}
            <Button variant="outline" onClick={() => setRefreshKey((k) => k + 1)} disabled={loading}>
              {loading && entries ? <Spinner data-icon="inline-start" /> : <RefreshCwIcon data-icon="inline-start" />}
              刷新
            </Button>
          </>
        }
      />

      <Toolbar>
        <ToggleGroup
          aria-label="时间范围"
          variant="outline"
          spacing={0}
          value={[hours]}
          onValueChange={(v) => v[0] && setHours(v[0])}
        >
          {RANGES.map((r) => (
            <ToggleGroupItem key={r.value} value={r.value}>
              {r.label}
            </ToggleGroupItem>
          ))}
        </ToggleGroup>
        <Combobox items={users} value={username} onValueChange={(v) => setUsername((v as string | null) || null)} autoHighlight>
          <ComboboxInput aria-label="用户" placeholder="全部用户" className="w-44" showClear={!!username} />
          <ComboboxContent>
            <ComboboxEmpty>24 小时内没有这个用户的记录</ComboboxEmpty>
            <ComboboxList>
              {(u: string) => (
                <ComboboxItem key={u} value={u}>
                  {u}
                </ComboboxItem>
              )}
            </ComboboxList>
          </ComboboxContent>
        </Combobox>
        <Select items={nodeItems} value={nodeId} onValueChange={(v) => setNodeId((v as string | null) ?? null)}>
          <SelectTrigger aria-label="节点" className="w-40">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {nodeItems.map((i) => (
              <SelectItem key={i.value ?? "all"} value={i.value}>
                {i.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {filtered ? (
          <Button variant="ghost" onClick={clearFilters}>
            <XIcon data-icon="inline-start" />
            清除筛选
          </Button>
        ) : null}
        <p className="ml-auto text-sm text-muted-foreground tabular-nums" aria-live="polite">
          {entries && !loading ? `${entries.length.toLocaleString("zh-CN")}${hasMore ? "+" : ""} 条` : ""}
        </p>
      </Toolbar>

      {error && !entries ? (
        <LoadError message={error} onRetry={() => setRefreshKey((k) => k + 1)} />
      ) : !entries ? (
        <TableFrame>
          <div className="flex flex-col gap-3 p-4" aria-hidden>
            {Array.from({ length: 8 }, (_, i) => (
              <Skeleton key={i} className="h-6 w-full" />
            ))}
          </div>
        </TableFrame>
      ) : entries.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <ScrollTextIcon />
            </EmptyMedia>
            <EmptyTitle>这段时间没有访问记录</EmptyTitle>
            <EmptyDescription>
              {filtered ? "换个时间范围，或清除用户、节点筛选再看。" : "用户通过节点上网时，节点会把连接记录上报到这里。"}
            </EmptyDescription>
          </EmptyHeader>
          {filtered ? (
            <EmptyContent>
              <Button variant="outline" onClick={clearFilters}>
                清除筛选
              </Button>
            </EmptyContent>
          ) : null}
        </Empty>
      ) : (
        <TableFrame className="flex min-h-0 flex-col">
          <div
            role="region"
            aria-label="访问记录列表"
            aria-busy={loading || undefined}
            tabIndex={0}
            className={cn(
              "max-h-[75svh] min-h-0 overflow-auto outline-none focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:ring-inset md:max-h-none",
              // 外层负责滚动，表头才能贴住顶部
              "[&>[data-slot=table-container]]:overflow-visible",
              loading && "opacity-60 transition-opacity"
            )}
          >
            <Table>
              <TableHeader className="sticky top-0 z-10 bg-card [&_th]:shadow-[inset_0_-1px_0_var(--color-border)] [&_tr]:border-b-0">
                <TableRow className="hover:bg-transparent">
                  <TableHead>时间</TableHead>
                  <TableHead>用户</TableHead>
                  <TableHead>来源</TableHead>
                  <TableHead>目标</TableHead>
                  <TableHead>网络</TableHead>
                  <TableHead className="hidden xl:table-cell">实际 IP</TableHead>
                  <TableHead className="hidden lg:table-cell">线路</TableHead>
                  <TableHead className="hidden md:table-cell">节点</TableHead>
                  <TableHead>结果</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {entries.map((e) => {
                  const o = outcomeOf(e.outcome)
                  const u = userOf(e)
                  return (
                    <TableRow key={e.id}>
                      <TableCell className="py-1.5 text-muted-foreground tabular-nums">
                        <time dateTime={e.created_at} title={time(e.created_at, true)}>
                          {time(e.created_at)}
                        </time>
                      </TableCell>
                      <TableCell className="py-1.5">
                        {username === u ? (
                          <span title={e.username}>{u}</span>
                        ) : (
                          <button
                            type="button"
                            title={`只看 ${u} 的记录`}
                            className="underline-offset-4 hover:underline focus-visible:underline focus-visible:outline-none"
                            onClick={() => setUsername(u)}
                          >
                            {u}
                          </button>
                        )}
                      </TableCell>
                      <TableCell className="py-1.5 font-mono text-xs">{sourceOf(e)}</TableCell>
                      <TableCell className="py-1.5 font-mono text-xs" title={e.destination}>
                        <span className="block max-w-80 truncate">{e.destination || "—"}</span>
                      </TableCell>
                      <TableCell className="py-1.5 font-mono text-xs text-muted-foreground uppercase">{e.network || "—"}</TableCell>
                      <TableCell className="hidden py-1.5 font-mono text-xs text-muted-foreground xl:table-cell">{e.remote_ip || "—"}</TableCell>
                      <TableCell className="hidden py-1.5 lg:table-cell" title={[e.protocol, e.inbound_tag].filter(Boolean).join(" · ")}>
                        <span className="block max-w-48 truncate">{lineLabel(e) || "—"}</span>
                      </TableCell>
                      <TableCell className="hidden py-1.5 md:table-cell">
                        {nodeId === e.node_id ? (
                          nodeLabel(e.node_id)
                        ) : (
                          <button
                            type="button"
                            title={`只看 ${nodeLabel(e.node_id)} 的记录`}
                            className="underline-offset-4 hover:underline focus-visible:underline focus-visible:outline-none"
                            onClick={() => setNodeId(e.node_id)}
                          >
                            {nodeLabel(e.node_id)}
                          </button>
                        )}
                      </TableCell>
                      <TableCell className="py-1.5">
                        <StatusBadge tone={o.tone} title={o.hint}>
                          {o.label}
                        </StatusBadge>
                      </TableCell>
                    </TableRow>
                  )
                })}
              </TableBody>
            </Table>
            <div className="flex flex-wrap items-center justify-center gap-3 border-t px-4 py-3 text-sm text-muted-foreground">
              {hasMore ? (
                <Button variant="outline" size="sm" onClick={loadMore} disabled={loadingMore}>
                  {loadingMore ? <Spinner data-icon="inline-start" /> : null}
                  加载更早的 {PAGE} 条
                </Button>
              ) : win ? (
                <span>
                  已显示 {time(win.since)} – {time(win.until)} 的全部记录
                </span>
              ) : null}
            </div>
          </div>
        </TableFrame>
      )}
    </Page>
  )
}
