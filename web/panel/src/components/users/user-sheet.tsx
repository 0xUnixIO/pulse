import * as React from "react"
import { format, parseISO } from "date-fns"
import {
  BanIcon,
  ExternalLinkIcon,
  EyeIcon,
  EyeOffIcon,
  KeyRoundIcon,
  MoreHorizontalIcon,
  PlayIcon,
  RefreshCwIcon,
  RotateCcwIcon,
  Trash2Icon,
} from "lucide-react"

import { CopyButton } from "@/components/copy-button"
import { LoadError } from "@/components/load-error"
import { StatusBadge } from "@/components/status-badge"
import { Button, buttonVariants } from "@/components/ui/button"
import { Card, CardAction, CardContent, CardHeader, CardTitle } from "@/components/ui/card"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput } from "@/components/ui/input-group"
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from "@/components/ui/sheet"
import { Progress } from "@/components/ui/progress"
import { Skeleton } from "@/components/ui/skeleton"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import { expiryLabel, formatBytes, formatDate, formatDateTime, formatRelative } from "@/lib/format"
import type { Line } from "@/lib/lines"
import type { Plan, UserGroup } from "@/lib/types"
import { cn } from "@/lib/utils"

import type { UserActions } from "./actions"
import {
  errorText,
  isOnline,
  nextResetAt,
  type NodeUsage,
  type PanelUser,
  portalUrl,
  resetLabel,
  STATUS_META,
  type SubLog,
  subUrl,
} from "./shared"
import { UsageBar } from "./usage-bar"
import { UserForm } from "./user-form"
import { UserLines } from "./user-lines"

export type UserTab = "overview" | "settings" | "lines" | "usage" | "subs"

export type UserSheetState =
  | { mode: "create" }
  /** password：刚创建时设的自助页密码，只在这次显示。 */
  | { mode: "view"; id: string; tab: UserTab; created?: { password: string } }

const TABS: { value: UserTab; label: string }[] = [
  { value: "overview", label: "概览" },
  { value: "settings", label: "设置" },
  { value: "lines", label: "线路" },
  { value: "usage", label: "用量" },
  { value: "subs", label: "订阅记录" },
]

const TONE_TEXT = { muted: "text-muted-foreground", success: "", warning: "text-warning", destructive: "text-destructive" } as const

function fullTime(v: string | undefined) {
  return v ? format(parseISO(v), "yyyy-MM-dd HH:mm:ss") : undefined
}

export function UserSheet({
  state,
  user,
  groups,
  groupsError,
  plans,
  lines,
  linesLoading,
  linesError,
  actions,
  onOpenChange,
  onTab,
  onRetryLines,
  onChanged,
  onCreated,
}: {
  state: UserSheetState | null
  /** view 模式下的用户（从列表里取）。 */
  user: PanelUser | null
  groups: UserGroup[] | null
  groupsError: string | null
  plans: Plan[]
  lines: Line[]
  linesLoading: boolean
  linesError: string | null
  actions: UserActions
  onOpenChange: (open: boolean) => void
  onTab: (tab: UserTab) => void
  onRetryLines: () => void
  onChanged: () => Promise<void>
  onCreated: (u: PanelUser, password: string) => Promise<void>
}) {
  // 保存后换一个 key 重建表单，让"改了哪些字段"的基准更新为刚保存的值
  const [formVersion, setFormVersion] = React.useState(0)
  const formProps = { plans, groups, groupsError, lines, linesLoading, linesError, onRetryLines }

  let body: React.ReactNode = null
  let title: React.ReactNode = null
  let description: React.ReactNode = null

  if (state?.mode === "create") {
    title = "添加用户"
    description = "填好额度、有效期和线路。创建后可以直接复制订阅链接发给用户。"
    body = <UserForm user={null} {...formProps} onCreated={onCreated} />
  } else if (state?.mode === "view" && user) {
    const s = STATUS_META[user.effective_status]
    title = (
      <span className="flex flex-wrap items-center gap-x-3 gap-y-1">
        <span className="min-w-0 truncate">{user.username}</span>
        <StatusBadge tone={s.tone} className="font-normal">
          {s.label}
        </StatusBadge>
      </span>
    )
    description = [user.note, `${formatDate(user.created_at)} 注册`].filter(Boolean).join(" · ")
    body = (
      <Tabs value={state.tab} onValueChange={(v) => onTab(v as UserTab)} className="min-h-0 flex-1 gap-0">
        <TabsList variant="line" className="w-full justify-start border-b px-4">
          {TABS.map((t) => (
            <TabsTrigger key={t.value} value={t.value} className="flex-none">
              {t.label}
            </TabsTrigger>
          ))}
        </TabsList>
        <TabsContent value="overview" className="min-h-0 flex-1 overflow-y-auto">
          <Overview
            user={user}
            groups={groups}
            plans={plans}
            actions={actions}
            created={state.created}
            onTab={onTab}
            onDeleted={() => onOpenChange(false)}
          />
        </TabsContent>
        <TabsContent value="settings" className="flex min-h-0 flex-1 flex-col">
          <UserForm
            key={`${user.id}-${formVersion}`}
            user={user}
            {...formProps}
            onSaved={async () => {
              await onChanged()
              setFormVersion((v) => v + 1)
            }}
          />
        </TabsContent>
        <TabsContent value="lines" className="flex min-h-0 flex-1 flex-col">
          <UserLines
            key={user.id}
            user={user}
            groups={groups}
            groupsError={groupsError}
            lines={lines}
            linesLoading={linesLoading}
            linesError={linesError}
            onRetry={onRetryLines}
            onSaved={onChanged}
          />
        </TabsContent>
        <TabsContent value="usage" className="min-h-0 flex-1 overflow-y-auto">
          <NodeUsageTab user={user} />
        </TabsContent>
        <TabsContent value="subs" className="min-h-0 flex-1 overflow-y-auto">
          <SubLogsTab user={user} />
        </TabsContent>
      </Tabs>
    )
  }

  return (
    <Sheet open={!!state} onOpenChange={onOpenChange}>
      <SheetContent className="gap-0 data-[side=right]:w-full data-[side=right]:sm:max-w-2xl">
        <SheetHeader className="border-b pr-12">
          <SheetTitle>{title}</SheetTitle>
          <SheetDescription>{description}</SheetDescription>
        </SheetHeader>
        {body}
      </SheetContent>
    </Sheet>
  )
}

// ── 概览 ─────────────────────────────────────────────────────

function Overview({
  user,
  groups,
  plans,
  actions,
  created,
  onTab,
  onDeleted,
}: {
  user: PanelUser
  groups: UserGroup[] | null
  plans: Plan[]
  actions: UserActions
  created?: { password: string }
  onTab: (tab: UserTab) => void
  onDeleted: () => void
}) {
  const limit = user.traffic_limit_bytes
  const used = user.used_bytes
  const pct = limit > 0 ? Math.round((used / limit) * 100) : null
  const exp = expiryLabel(user.expire_at, "永久有效")
  const next = nextResetAt(user.data_limit_reset_strategy, user.last_traffic_reset_at, user.created_at)
  const stacked = user.plan_traffic_limit_bytes > 0 && user.plan_traffic_limit_bytes < limit && next
  const online = isOnline(user)
  const memberOf = groups?.filter((g) => g.member_ids?.includes(user.id)) ?? []
  const plan = plans.find((p) => p.id === user.current_plan_id)
  const sub = user.sub_token ? subUrl(user.sub_token) : ""
  const portal = user.sub_token ? portalUrl(user.sub_token) : ""

  return (
    <div className="flex flex-col gap-4 p-4">
      {created ? <CreatedNotice user={user} password={created.password} /> : null}

      <div className="flex flex-wrap items-center gap-2">
        <Button variant="outline" onClick={() => actions.resetTraffic(user)}>
          <RotateCcwIcon data-icon="inline-start" />
          重置流量
        </Button>
        {user.status === "disabled" ? (
          <Button variant="outline" onClick={() => actions.setStatus(user, "active")}>
            <PlayIcon data-icon="inline-start" />
            启用
          </Button>
        ) : (
          <Button variant="outline" onClick={() => actions.setStatus(user, "disabled")}>
            <BanIcon data-icon="inline-start" />
            停用
          </Button>
        )}
        <DropdownMenu>
          <DropdownMenuTrigger render={<Button variant="ghost" size="icon" aria-label={`${user.username} 的更多操作`} />}>
            <MoreHorizontalIcon />
          </DropdownMenuTrigger>
          <DropdownMenuContent align="start" className="w-48">
            <DropdownMenuItem onClick={() => actions.regenerateToken(user)}>
              <RefreshCwIcon />
              重新生成订阅令牌
            </DropdownMenuItem>
            <DropdownMenuItem onClick={() => actions.resetSecret(user)}>
              <KeyRoundIcon />
              重置代理密码
            </DropdownMenuItem>
            <DropdownMenuSeparator />
            <DropdownMenuItem variant="destructive" onClick={() => actions.remove(user, onDeleted)}>
              <Trash2Icon />
              删除用户
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </div>

      <Card size="sm">
        <CardHeader>
          <CardTitle>本周期流量</CardTitle>
          <CardAction className="text-sm text-muted-foreground">{resetLabel(user.data_limit_reset_strategy)}</CardAction>
        </CardHeader>
        <CardContent className="flex flex-col gap-2">
          <div className="flex flex-wrap items-baseline justify-between gap-x-3">
            <span className="text-2xl font-semibold tabular-nums">{formatBytes(used)}</span>
            <span className="text-sm text-muted-foreground tabular-nums">
              {limit > 0 ? `共 ${formatBytes(limit)}，已用 ${pct}%` : "不限流量"}
            </span>
          </div>
          <UsageBar used={used} limit={limit} />
          <p className="text-sm text-muted-foreground tabular-nums">
            上传 {formatBytes(user.upload_bytes)} · 下载 {formatBytes(user.download_bytes)}
          </p>
          <p className="text-sm text-muted-foreground">
            {next ? `下次按周期重置：${formatDate(next)}` : "不按周期重置"}
            {stacked ? `，届时额度恢复为 ${formatBytes(user.plan_traffic_limit_bytes)}` : ""}
          </p>
          {user.queued_periods > 0 ? (
            <p className="text-sm text-muted-foreground">
              还有 {user.queued_periods} 期待开始，共 {user.queued_bytes > 0 ? formatBytes(user.queued_bytes) : "不限流量"}、{user.queued_days} 天
              {user.auto_traffic_reset ? "，流量用完自动开始" : ""}
            </p>
          ) : null}
        </CardContent>
      </Card>

      <div className="grid gap-4 sm:grid-cols-2">
        <Card size="sm">
          <CardHeader>
            <CardTitle>有效期</CardTitle>
          </CardHeader>
          <CardContent className="flex flex-col gap-1">
            <span className={cn("text-base font-medium", TONE_TEXT[exp.tone])}>{exp.text}</span>
            <span className="text-sm text-muted-foreground" title={fullTime(user.expire_at)}>
              {user.expire_at ? `${formatDate(user.expire_at)} 到期` : "不会过期"}
            </span>
          </CardContent>
        </Card>
        <Card size="sm">
          <CardHeader>
            <CardTitle>在线</CardTitle>
          </CardHeader>
          <CardContent className="flex flex-col gap-1">
            {online ? (
              <>
                <StatusBadge tone="success" className="text-base font-medium">
                  在线
                </StatusBadge>
                <span className="text-sm text-muted-foreground tabular-nums">
                  {user.devices} 台设备 · {user.connections} 个连接
                </span>
              </>
            ) : (
              <>
                <span className="text-base font-medium">{user.online_at ? formatRelative(user.online_at) : "从未连接"}</span>
                <span className="text-sm text-muted-foreground" title={fullTime(user.online_at)}>
                  {user.online_at ? `最近在线 ${formatDateTime(user.online_at)}` : "还没有用过任何线路"}
                </span>
              </>
            )}
          </CardContent>
        </Card>
      </div>

      <Card size="sm">
        <CardHeader>
          <CardTitle>订阅</CardTitle>
        </CardHeader>
        <CardContent className="flex flex-col gap-3">
          <LinkRow label="订阅链接" value={sub} copyLabel="复制订阅链接" />
          <LinkRow label="自助页" value={portal} copyLabel="复制自助页链接" openLabel="打开自助页" />
          <SecretRow user={user} />
        </CardContent>
      </Card>

      <Card size="sm">
        <CardHeader>
          <CardTitle>账号</CardTitle>
        </CardHeader>
        <CardContent>
          <dl className="grid grid-cols-[6rem_1fr] gap-x-3 gap-y-2 text-sm">
            <dt className="text-muted-foreground">用户组</dt>
            <dd>
              <button
                type="button"
                className="text-left underline-offset-4 hover:underline focus-visible:underline focus-visible:outline-none"
                onClick={() => onTab("lines")}
              >
                {groups === null ? "…" : memberOf.length ? memberOf.map((g) => g.name).join("、") : "未加入"}
              </button>
            </dd>
            <dt className="text-muted-foreground">套餐</dt>
            <dd>{plan?.name ?? (user.current_plan_id ? "已删除的套餐" : "—")}</dd>
            <dt className="text-muted-foreground">邮箱</dt>
            <dd className="break-all">{user.email || "—"}</dd>
            <dt className="text-muted-foreground">注册时间</dt>
            <dd title={fullTime(user.created_at)}>{formatDateTime(user.created_at)}</dd>
            <dt className="text-muted-foreground">上次重置</dt>
            <dd title={fullTime(user.last_traffic_reset_at)}>{user.last_traffic_reset_at ? formatDateTime(user.last_traffic_reset_at) : "从未"}</dd>
          </dl>
        </CardContent>
      </Card>
    </div>
  )
}

/** 刚创建：给出要发给用户的信息，密码只在这里出现一次。 */
function CreatedNotice({ user, password }: { user: PanelUser; password: string }) {
  const token = user.sub_token ?? ""
  const text = [
    `用户名：${user.username}`,
    password ? `自助页密码：${password}` : "",
    token ? `订阅链接：${subUrl(token)}` : "",
    token ? `自助页：${portalUrl(token)}` : "",
  ]
    .filter(Boolean)
    .join("\n")
  return (
    <div role="status" className="flex flex-col gap-2 rounded-lg border bg-muted/40 p-3 text-sm">
      <p className="font-medium">已创建 {user.username}，把下面的信息发给用户</p>
      {password ? (
        <p className="text-muted-foreground">
          自助页密码 <code className="rounded bg-background px-1.5 py-0.5 font-mono text-foreground">{password}</code>
          ，关掉后不再显示。
        </p>
      ) : null}
      <div>
        <CopyButton value={text} variant="outline">
          复制账号信息
        </CopyButton>
      </div>
    </div>
  )
}

function LinkRow({ label, value, copyLabel, openLabel }: { label: string; value: string; copyLabel: string; openLabel?: string }) {
  const id = React.useId()
  return (
    <div className="flex flex-col gap-1.5">
      <label htmlFor={id} className="text-sm text-muted-foreground">
        {label}
      </label>
      <InputGroup>
        <InputGroupInput id={id} readOnly value={value || "没有订阅令牌"} className="font-mono text-xs" onFocus={(e) => e.currentTarget.select()} />
        {value ? (
          <InputGroupAddon align="inline-end">
            {openLabel ? (
              <a
                href={value}
                target="_blank"
                rel="noreferrer"
                aria-label={openLabel}
                title={openLabel}
                className={buttonVariants({ variant: "ghost", size: "icon-xs" })}
              >
                <ExternalLinkIcon />
              </a>
            ) : null}
            <CopyButton value={value} label={copyLabel} size="icon-xs" />
          </InputGroupAddon>
        ) : null}
      </InputGroup>
    </div>
  )
}

function SecretRow({ user }: { user: PanelUser }) {
  const [show, setShow] = React.useState(false)
  const id = React.useId()
  const secret = user.secret ?? ""
  return (
    <div className="flex flex-col gap-1.5">
      <label htmlFor={id} className="text-sm text-muted-foreground">
        代理密码
      </label>
      <InputGroup>
        <InputGroupInput id={id} readOnly autoComplete="off" type={show ? "text" : "password"} value={secret} className="font-mono text-xs" />
        <InputGroupAddon align="inline-end">
          <InputGroupButton size="icon-xs" aria-label={show ? "隐藏代理密码" : "显示代理密码"} title={show ? "隐藏" : "显示"} onClick={() => setShow((v) => !v)}>
            {show ? <EyeOffIcon /> : <EyeIcon />}
          </InputGroupButton>
          {secret ? <CopyButton value={secret} label="复制代理密码" size="icon-xs" /> : null}
        </InputGroupAddon>
      </InputGroup>
      <p className="text-xs text-muted-foreground">节点用它认证这个用户（AnyTLS 直接用，SS 的密钥由它派生）。客户端从订阅里拿，一般不用手动发。</p>
    </div>
  )
}

// ── 用量明细 ─────────────────────────────────────────────────

function NodeUsageTab({ user }: { user: PanelUser }) {
  const onAuthError = useAuthErrorHandler()
  const [rows, setRows] = React.useState<NodeUsage[] | null>(null)
  const [error, setError] = React.useState<string | null>(null)

  const load = React.useCallback(async () => {
    try {
      const r = await api.get<{ usage: NodeUsage[] }>(`/users/${user.id}/node-usage`)
      setRows(r.usage)
      setError(null)
    } catch (e) {
      if (!onAuthError(e)) setError(errorText(e, "加载用量失败"))
    }
  }, [user.id, onAuthError])

  React.useEffect(() => {
    load()
  }, [load])

  const since = user.last_traffic_reset_at ?? user.created_at
  const total = rows?.reduce((s, r) => s + r.total_bytes, 0) ?? 0

  return (
    <div className="flex flex-col gap-3 p-4">
      <p className="text-sm text-muted-foreground">
        自 {formatDate(since)}（上次{user.last_traffic_reset_at ? "重置" : "注册"}）起各节点的计费流量，已按线路倍率折算。
        {rows?.length ? `合计 ${formatBytes(total)}。` : ""}
      </p>
      {error && rows === null ? (
        <LoadError message={error} onRetry={load} />
      ) : rows === null ? (
        <div className="flex flex-col gap-2">
          {Array.from({ length: 3 }, (_, i) => (
            <Skeleton key={i} className="h-9 w-full" />
          ))}
        </div>
      ) : rows.length === 0 ? (
        <p className="rounded-lg border py-8 text-center text-sm text-muted-foreground">这个周期还没有用量</p>
      ) : (
        <div className="overflow-hidden rounded-lg border">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>节点</TableHead>
                <TableHead className="hidden text-right sm:table-cell">上传</TableHead>
                <TableHead className="hidden text-right sm:table-cell">下载</TableHead>
                <TableHead className="text-right">合计</TableHead>
                <TableHead className="w-28">占比</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {rows.map((r) => {
                const share = total > 0 ? Math.round((r.total_bytes / total) * 100) : 0
                return (
                  <TableRow key={r.node_id || "legacy"}>
                    <TableCell className="max-w-48 truncate font-medium" title={r.node_name}>
                      {r.node_name}
                    </TableCell>
                    <TableCell className="hidden text-right tabular-nums sm:table-cell">{formatBytes(r.upload_bytes)}</TableCell>
                    <TableCell className="hidden text-right tabular-nums sm:table-cell">{formatBytes(r.download_bytes)}</TableCell>
                    <TableCell className="text-right tabular-nums">{formatBytes(r.total_bytes)}</TableCell>
                    <TableCell>
                      <div className="flex items-center gap-2">
                        <Progress value={share} aria-label={`${r.node_name} 占 ${share}%`} className="flex-1" />
                        <span className="w-9 text-right text-xs text-muted-foreground tabular-nums">{share}%</span>
                      </div>
                    </TableCell>
                  </TableRow>
                )
              })}
            </TableBody>
          </Table>
        </div>
      )}
    </div>
  )
}

// ── 订阅记录 ─────────────────────────────────────────────────

/** 后端每个用户只保留最近 50 条。 */
const SUB_LOG_LIMIT = 50

function SubLogsTab({ user }: { user: PanelUser }) {
  const onAuthError = useAuthErrorHandler()
  const [logs, setLogs] = React.useState<SubLog[] | null>(null)
  const [error, setError] = React.useState<string | null>(null)

  const load = React.useCallback(async () => {
    try {
      const r = await api.get<{ logs: SubLog[] }>(`/users/${user.id}/sub-logs?limit=${SUB_LOG_LIMIT}`)
      setLogs(r.logs)
      setError(null)
    } catch (e) {
      if (!onAuthError(e)) setError(errorText(e, "加载订阅记录失败"))
    }
  }, [user.id, onAuthError])

  React.useEffect(() => {
    load()
  }, [load])

  return (
    <div className="flex flex-col gap-3 p-4">
      <p className="text-sm text-muted-foreground">客户端每次更新订阅记一条，保留最近 {SUB_LOG_LIMIT} 条。可以看出用户还在不在用、在哪些设备上用。</p>
      {error && logs === null ? (
        <LoadError message={error} onRetry={load} />
      ) : logs === null ? (
        <div className="flex flex-col gap-2">
          {Array.from({ length: 4 }, (_, i) => (
            <Skeleton key={i} className="h-9 w-full" />
          ))}
        </div>
      ) : logs.length === 0 ? (
        <p className="rounded-lg border py-8 text-center text-sm text-muted-foreground">还没有拉取过订阅</p>
      ) : (
        <div className="overflow-hidden rounded-lg border">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>时间</TableHead>
                <TableHead>IP</TableHead>
                <TableHead>客户端</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {logs.map((l) => (
                <TableRow key={l.id}>
                  <TableCell className="whitespace-nowrap" title={fullTime(l.accessed_at)}>
                    {formatRelative(l.accessed_at)}
                  </TableCell>
                  <TableCell className="font-mono text-xs whitespace-nowrap">{l.ip || "—"}</TableCell>
                  <TableCell className="max-w-64 truncate text-muted-foreground" title={l.user_agent}>
                    {l.user_agent || "—"}
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      )}
    </div>
  )
}
