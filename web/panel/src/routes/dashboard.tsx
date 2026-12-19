import * as React from "react"
import { Link } from "@tanstack/react-router"
import {
  CalendarClockIcon,
  ChartLineIcon,
  CircleCheckIcon,
  ExternalLinkIcon,
  LifeBuoyIcon,
  RotateCwIcon,
  ServerOffIcon,
  UsersIcon,
} from "lucide-react"

import { LoadError } from "@/components/load-error"
import { nodeState, toneText } from "@/components/nodes/node-api"
import { Page, PageHeader } from "@/components/page"
import { StatusBadge } from "@/components/status-badge"
import { Button } from "@/components/ui/button"
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { Progress } from "@/components/ui/progress"
import { Skeleton } from "@/components/ui/skeleton"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import { daysUntil, expiryLabel, formatBytes, formatDate, formatDateTime, formatNodePrice, formatRelative } from "@/lib/format"
import { cn } from "@/lib/utils"
import type { Node, NodesResponse, Summary, User, UsersResponse } from "@/lib/types"

/** 机器提前这么多天提醒续费（要留出付款时间）。 */
const NODE_RENEW_DAYS = 14
/** 用户提前这么多天提醒（和后端 expiring_users_count 一致）。 */
const USER_EXPIRE_DAYS = 7
/** 流量用到这个比例算"快用完"。 */
const QUOTA_WARN = 0.9
/** 每组最多列这么多条，其余给个"还有 N 个"。 */
const LIST_MAX = 6
const REFRESH_MS = 60_000

type Ticket = { id: string; username: string; title: string; status: string; updated_at: string }

type Result<T> = { ok: true; data: T } | { ok: false; error: string }
type Data = { stats: Result<Summary>; nodes: Result<Node[]>; users: Result<User[]>; tickets: Result<Ticket[]> }

export default function DashboardPage() {
  const onAuthError = useAuthErrorHandler()
  const [data, setData] = React.useState<Data | null>(null)
  const [refreshing, setRefreshing] = React.useState(false)

  const load = React.useCallback(async () => {
    setRefreshing(true)
    const wrap = async <T,>(p: Promise<T>): Promise<Result<T>> => {
      try {
        return { ok: true, data: await p }
      } catch (e) {
        if (onAuthError(e)) throw e
        return { ok: false, error: e instanceof Error ? e.message : "加载失败" }
      }
    }
    try {
      const [stats, nodes, users, tickets] = await Promise.all([
        wrap(api.get<Summary>("/stats")),
        wrap(api.get<NodesResponse>("/nodes").then((r) => r.nodes)),
        wrap(api.get<UsersResponse>("/users").then((r) => r.users.filter((u) => !u.is_admin))),
        wrap(api.get<{ tickets: Ticket[] }>("/tickets").then((r) => r.tickets)),
      ])
      setData({ stats, nodes, users, tickets })
    } catch {
      // 登录失效，已跳转
    } finally {
      setRefreshing(false)
    }
  }, [onAuthError])

  React.useEffect(() => {
    load()
    const t = setInterval(load, REFRESH_MS)
    return () => clearInterval(t)
  }, [load])

  const grafana = data?.stats.ok ? data.stats.data.grafana_url : ""
  // 四个接口全挂了才整页报错；只挂一部分时各卡片自己显示
  const fatal = data && !data.stats.ok && !data.nodes.ok && !data.users.ok && !data.tickets.ok ? data.stats.error : null

  return (
    <Page>
      <PageHeader
        title="仪表盘"
        description="今天需要处理的事。流量曲线和三网延迟在 Grafana 里看。"
        actions={
          <>
            <Button variant="outline" onClick={load} disabled={refreshing}>
              <RotateCwIcon data-icon="inline-start" className={refreshing ? "animate-spin" : undefined} />
              刷新
            </Button>
            {grafana ? (
              <Button variant="outline" nativeButton={false} render={<a href={grafana} target="_blank" rel="noopener noreferrer" />}>
                <ChartLineIcon data-icon="inline-start" />
                流量图表
                <ExternalLinkIcon data-icon="inline-end" className="text-muted-foreground" />
                <span className="sr-only">（在 Grafana 中打开）</span>
              </Button>
            ) : null}
          </>
        }
      />

      {fatal ? (
        <LoadError message={fatal} onRetry={load} />
      ) : (
        <>
          <Overview data={data} />
          <div className="grid gap-4 lg:grid-cols-2">
            <RenewCard nodes={data?.nodes} />
            <OfflineCard nodes={data?.nodes} />
            <TicketsCard tickets={data?.tickets} />
            <UsersCard users={data?.users} />
          </div>
        </>
      )}
    </Page>
  )
}

// ── 顶部几个数 ─────────────────────────────────────────────────────

function Overview({ data }: { data: Data | null }) {
  const stats = data?.stats.ok ? data.stats.data : null
  const users = data?.users.ok ? data.users.data : null
  const nodes = data?.nodes.ok ? data.nodes.data : null
  const tickets = data?.tickets.ok ? data.tickets.data : null

  // 用户按状态数，直接用用户列表（后端 /v1/stats 的用户数把管理员也算进去了）
  const by = (s: string) => users?.filter((u) => (u.effective_status ?? u.status) === s).length ?? 0
  const enabled = nodes?.filter((n) => !n.disabled) ?? []
  const online = enabled.filter((n) => n.online).length
  const open = tickets?.filter((t) => t.status === "open").length ?? stats?.open_tickets_count

  return (
    <div className="grid grid-cols-2 gap-3 lg:grid-cols-4">
      <Tile
        to="/panel/users"
        search={{ status: "active" }}
        label="正常用户"
        value={users ? by("active") : null}
        detail={users ? `共 ${users.length} · 过期 ${by("expired")} · 超额 ${by("limited")} · 停用 ${by("disabled")}` : null}
      />
      <Tile
        to="/panel/users"
        label="在线用户"
        value={stats ? stats.online_users_count : null}
        detail={stats ? `${stats.total_connections} 个连接 · ${stats.total_devices} 台设备` : null}
      />
      <Tile
        to="/panel/nodes"
        label="在线节点"
        value={nodes ? `${online} / ${enabled.length}` : null}
        detail={nodes ? (enabled.length - online ? `${enabled.length - online} 台离线` : "全部在线") : null}
        tone={nodes && enabled.length - online ? "destructive" : undefined}
      />
      <Tile
        to="/panel/tickets"
        label="待回复工单"
        value={open ?? null}
        detail={open == null ? null : open ? "用户在等回复" : "都处理完了"}
        tone={open ? "warning" : undefined}
      />
    </div>
  )
}

function Tile({
  to,
  search,
  label,
  value,
  detail,
  tone,
}: {
  to: "/panel/users" | "/panel/nodes" | "/panel/tickets"
  search?: { status?: "active" }
  label: string
  value: React.ReactNode
  detail: React.ReactNode
  tone?: "warning" | "destructive"
}) {
  return (
    <Link
      to={to}
      search={search}
      className="rounded-xl bg-card p-3 ring-1 ring-foreground/10 transition-colors outline-none hover:bg-muted/50 focus-visible:ring-3 focus-visible:ring-ring/50"
    >
      <p className="text-sm text-muted-foreground">{label}</p>
      {value === null ? (
        <>
          <Skeleton className="mt-1.5 h-7 w-16" />
          <Skeleton className="mt-1.5 h-4 w-28" />
        </>
      ) : (
        <>
          <p className="mt-0.5 text-2xl font-semibold tabular-nums">{value}</p>
          <p className={cn("truncate text-xs text-muted-foreground", tone && toneText[tone])}>{detail}</p>
        </>
      )}
    </Link>
  )
}

// ── 需要处理的事 ──────────────────────────────────────────────────

function Section({
  icon: Icon,
  title,
  description,
  to,
  linkText,
  result,
  children,
}: {
  icon: React.ComponentType<{ className?: string }>
  title: string
  description: string
  to: "/panel/users" | "/panel/nodes" | "/panel/tickets"
  linkText: string
  result: Result<unknown> | undefined
  children: React.ReactNode
}) {
  return (
    <Card>
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          <Icon className="size-4 text-muted-foreground" />
          {title}
        </CardTitle>
        <CardDescription>{description}</CardDescription>
        <CardAction>
          <Button variant="ghost" size="sm" nativeButton={false} render={<Link to={to} />}>
            {linkText}
          </Button>
        </CardAction>
      </CardHeader>
      <CardContent>
        {!result ? (
          <div className="flex flex-col gap-2">
            <Skeleton className="h-5 w-full" />
            <Skeleton className="h-5 w-2/3" />
          </div>
        ) : !result.ok ? (
          <p className="text-sm text-destructive" role="alert">
            加载失败：{result.error}
          </p>
        ) : (
          children
        )}
      </CardContent>
    </Card>
  )
}

/** 没有要处理的事时的一行字。 */
function AllClear({ children }: { children: React.ReactNode }) {
  return (
    <p className="flex items-center gap-2 text-sm text-muted-foreground">
      <CircleCheckIcon className="size-4 text-success" aria-hidden />
      {children}
    </p>
  )
}

function More({ n }: { n: number }) {
  return n > 0 ? <li className="pt-1 text-sm text-muted-foreground">还有 {n} 个</li> : null
}

function RenewCard({ nodes }: { nodes: Result<Node[]> | undefined }) {
  const due = nodes?.ok
    ? nodes.data
        .filter((n) => !n.disabled && n.expire_at)
        .map((n) => ({ n, days: daysUntil(n.expire_at) ?? Infinity }))
        .filter((x) => x.days <= NODE_RENEW_DAYS)
        .sort((a, b) => a.days - b.days)
    : []
  return (
    <Section
      icon={CalendarClockIcon}
      title="机器续费"
      description={`已过期和 ${NODE_RENEW_DAYS} 天内到期的机器`}
      to="/panel/nodes"
      linkText="全部节点"
      result={nodes}
    >
      {due.length === 0 ? (
        <AllClear>{NODE_RENEW_DAYS} 天内没有要续费的机器</AllClear>
      ) : (
        <ul className="divide-y">
          {due.slice(0, LIST_MAX).map(({ n }) => {
            const exp = expiryLabel(n.expire_at)
            const price = formatNodePrice(n)
            return (
              <li key={n.id} className="flex flex-wrap items-center gap-x-3 gap-y-1 py-2 text-sm first:pt-0 last:pb-0">
                <Link to="/panel/nodes/$nodeId" params={{ nodeId: n.id }} className="min-w-0 truncate font-medium underline-offset-4 hover:underline">
                  {n.name}
                </Link>
                <span className={cn("whitespace-nowrap", toneText[exp.tone])} title={`${formatDate(n.expire_at)} 到期`}>
                  {exp.text}
                </span>
                {price ? <span className="text-muted-foreground tabular-nums">{price}</span> : null}
                {n.panel_url ? (
                  <a
                    href={n.panel_url}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="ml-auto inline-flex items-center gap-1 text-muted-foreground underline-offset-4 hover:text-foreground hover:underline"
                  >
                    去续费
                    <ExternalLinkIcon className="size-3.5" aria-hidden />
                    <span className="sr-only">（打开 {n.name} 的服务商控制台）</span>
                  </a>
                ) : null}
              </li>
            )
          })}
          <More n={due.length - LIST_MAX} />
        </ul>
      )}
    </Section>
  )
}

function OfflineCard({ nodes }: { nodes: Result<Node[]> | undefined }) {
  const offline = nodes?.ok ? nodes.data.filter((n) => !n.disabled && !n.online) : []
  return (
    <Section icon={ServerOffIcon} title="离线节点" description="已启用但没连上面板的节点" to="/panel/nodes" linkText="全部节点" result={nodes}>
      {offline.length === 0 ? (
        <AllClear>{nodes?.ok && nodes.data.length === 0 ? "还没有节点" : "启用的节点都在线"}</AllClear>
      ) : (
        <ul className="flex flex-wrap gap-x-4 gap-y-2">
          {offline.map((n) => {
            const s = nodeState(n)
            return (
              <li key={n.id} className="inline-flex items-center gap-1.5 text-sm">
                <Link to="/panel/nodes/$nodeId" params={{ nodeId: n.id }} className="font-medium underline-offset-4 hover:underline">
                  {n.name}
                </Link>
                <StatusBadge tone={s.tone} className="text-xs text-muted-foreground">
                  {s.text}
                </StatusBadge>
              </li>
            )
          })}
        </ul>
      )}
    </Section>
  )
}

function TicketsCard({ tickets }: { tickets: Result<Ticket[]> | undefined }) {
  const open = tickets?.ok ? tickets.data.filter((t) => t.status === "open") : []
  return (
    <Section icon={LifeBuoyIcon} title="待回复工单" description="用户发了消息、还没回复的工单" to="/panel/tickets" linkText="全部工单" result={tickets}>
      {open.length === 0 ? (
        <AllClear>没有待回复的工单</AllClear>
      ) : (
        <ul className="divide-y">
          {open.slice(0, LIST_MAX).map((t) => (
            <li key={t.id} className="flex items-baseline gap-3 py-2 text-sm first:pt-0 last:pb-0">
              <Link to="/panel/tickets" search={{ id: t.id }} className="min-w-0 flex-1 truncate font-medium underline-offset-4 hover:underline">
                {t.title || "（无标题）"}
              </Link>
              <span className="shrink-0 text-muted-foreground">{t.username}</span>
              <span className="shrink-0 text-xs text-muted-foreground" title={formatDateTime(t.updated_at)}>
                {formatRelative(t.updated_at)}
              </span>
            </li>
          ))}
          <More n={open.length - LIST_MAX} />
        </ul>
      )}
    </Section>
  )
}

function UsersCard({ users }: { users: Result<User[]> | undefined }) {
  const list = users?.ok ? users.data : []
  const status = (u: User) => u.effective_status ?? u.status
  const expiring = list
    .filter((u) => status(u) === "active" && u.expire_at)
    .map((u) => ({ u, days: daysUntil(u.expire_at) ?? Infinity }))
    .filter((x) => x.days >= 0 && x.days <= USER_EXPIRE_DAYS)
    .sort((a, b) => a.days - b.days)
  const nearQuota = list
    .filter((u) => status(u) === "active" && u.traffic_limit_bytes > 0 && u.used_bytes / u.traffic_limit_bytes >= QUOTA_WARN)
    .sort((a, b) => b.used_bytes / b.traffic_limit_bytes - a.used_bytes / a.traffic_limit_bytes)
  const expired = list.filter((u) => status(u) === "expired").length
  const limited = list.filter((u) => status(u) === "limited").length
  const nothing = !expiring.length && !nearQuota.length && !expired && !limited

  return (
    <Section
      icon={UsersIcon}
      title="用户提醒"
      description={`${USER_EXPIRE_DAYS} 天内到期、流量用了 ${QUOTA_WARN * 100}% 以上的用户`}
      to="/panel/users"
      linkText="全部用户"
      result={users}
    >
      {nothing ? (
        <AllClear>没有快到期或流量快用完的用户</AllClear>
      ) : (
        <div className="flex flex-col gap-4">
          {expiring.length ? (
            <div className="flex flex-col gap-1.5">
              <Link to="/panel/users" search={{ status: "expiring" }} className="w-fit text-sm font-medium underline-offset-4 hover:underline">
                快到期
              </Link>
              <ul className="flex flex-col gap-1.5">
                {expiring.slice(0, LIST_MAX).map(({ u }) => {
                  const exp = expiryLabel(u.expire_at)
                  return (
                    <li key={u.id} className="flex items-center justify-between gap-3 text-sm">
                      <UserLink name={u.username} />
                      <span className={cn("shrink-0", toneText[exp.tone])} title={`${formatDate(u.expire_at)} 到期`}>
                        {exp.text}
                      </span>
                    </li>
                  )
                })}
                <More n={expiring.length - LIST_MAX} />
              </ul>
            </div>
          ) : null}
          {nearQuota.length ? (
            <div className="flex flex-col gap-1.5">
              <p className="text-sm font-medium">流量快用完</p>
              <ul className="flex flex-col gap-2">
                {nearQuota.slice(0, LIST_MAX).map((u) => {
                  const ratio = u.used_bytes / u.traffic_limit_bytes
                  return (
                    <li key={u.id} className="flex flex-col gap-1 text-sm">
                      <div className="flex items-center justify-between gap-3">
                        <UserLink name={u.username} />
                        <span className="shrink-0 text-xs text-muted-foreground tabular-nums">
                          {formatBytes(u.used_bytes)} / {formatBytes(u.traffic_limit_bytes)}
                        </span>
                      </div>
                      <Progress
                        value={Math.min(100, Math.round(ratio * 100))}
                        aria-label={`${u.username} 已用 ${Math.round(ratio * 100)}% 流量`}
                        className={ratio >= 1 ? "[&_[data-slot=progress-indicator]]:bg-destructive" : "[&_[data-slot=progress-indicator]]:bg-warning"}
                      />
                    </li>
                  )
                })}
                <More n={nearQuota.length - LIST_MAX} />
              </ul>
            </div>
          ) : null}
          {expired || limited ? (
            <p className="text-sm text-muted-foreground">
              另有{" "}
              {expired ? (
                <Link to="/panel/users" search={{ status: "expired" }} className="underline underline-offset-4">
                  {expired} 人已过期
                </Link>
              ) : null}
              {expired && limited ? "，" : null}
              {limited ? (
                <Link to="/panel/users" search={{ status: "limited" }} className="underline underline-offset-4">
                  {limited} 人流量超额被暂停
                </Link>
              ) : null}
              ，可在用户页续期或重置流量。
            </p>
          ) : null}
        </div>
      )}
    </Section>
  )
}

function UserLink({ name }: { name: string }) {
  return (
    <Link to="/panel/users" search={{ q: name }} className="min-w-0 truncate underline-offset-4 hover:underline">
      {name}
    </Link>
  )
}
