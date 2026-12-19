import * as React from "react"
import { useNavigate, useSearch } from "@tanstack/react-router"
import {
  BanIcon,
  CopyIcon,
  MoreHorizontalIcon,
  PencilIcon,
  PlayIcon,
  PlusIcon,
  RotateCcwIcon,
  SearchIcon,
  SearchXIcon,
  Trash2Icon,
  UsersIcon,
} from "lucide-react"

import { LoadError } from "@/components/load-error"
import { Page, PageHeader, TableFrame, Toolbar } from "@/components/page"
import { StatusBadge } from "@/components/status-badge"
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
import { useUserActions } from "@/components/users/actions"
import {
  errorText,
  isOnline,
  matchStatus,
  type PanelUser,
  STATUS_FILTERS,
  STATUS_META,
  type StatusFilter,
  type UsersResponse,
} from "@/components/users/shared"
import { UsageBar } from "@/components/users/usage-bar"
import { UserSheet, type UserSheetState, type UserTab } from "@/components/users/user-sheet"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import { expiryLabel, formatBytes, formatDate, formatDateTime, formatRelative } from "@/lib/format"
import { useLines } from "@/lib/lines"
import type { Plan, PlansResponse, UserGroup, UserGroupsResponse } from "@/lib/types"
import { cn } from "@/lib/utils"

const TONE_TEXT = { muted: "text-muted-foreground", success: "", warning: "text-warning", destructive: "text-destructive" } as const

export default function UsersPage() {
  const onAuthError = useAuthErrorHandler()
  const { lines, loading: linesLoading, error: linesError, reload: reloadLines } = useLines()
  const [users, setUsers] = React.useState<PanelUser[] | null>(null)
  const [loadError, setLoadError] = React.useState<string | null>(null)
  const [groups, setGroups] = React.useState<UserGroup[] | null>(null)
  const [groupsError, setGroupsError] = React.useState<string | null>(null)
  const [plans, setPlans] = React.useState<Plan[]>([])
  const search = useSearch({ from: "/panel/users" })
  const navigate = useNavigate({ from: "/panel/users" })
  // 搜索词只在进页面时从网址取（仪表盘点用户名进来）；输入时不回写网址，免得打断中文输入法
  const [query, setQuery] = React.useState(search.q ?? "")
  const filter: StatusFilter = search.status ?? "all"
  const setFilter = (f: StatusFilter) => navigate({ search: f === "all" ? {} : { status: f }, replace: true })
  const [sheet, setSheet] = React.useState<UserSheetState | null>(null)

  const loadUsers = React.useCallback(async () => {
    try {
      const r = await api.get<UsersResponse>("/users")
      // 管理员账号也在用户表里，这里只管订阅用户；新注册的排前面
      setUsers(
        r.users.filter((u) => !u.is_admin).sort((a, b) => Date.parse(b.created_at) - Date.parse(a.created_at) || b.id.localeCompare(a.id))
      )
      setLoadError(null)
    } catch (e) {
      if (!onAuthError(e)) setLoadError(errorText(e, "加载用户失败"))
    }
  }, [onAuthError])

  const loadGroups = React.useCallback(async () => {
    try {
      const r = await api.get<UserGroupsResponse>("/user-groups")
      setGroups(r.user_groups)
      setGroupsError(null)
    } catch (e) {
      if (!onAuthError(e)) setGroupsError(errorText(e, "加载用户组失败"))
    }
  }, [onAuthError])

  React.useEffect(() => {
    loadUsers()
    loadGroups()
    // 套餐只用来"按套餐填写"和显示套餐名，取不到不影响其他功能
    api
      .get<PlansResponse>("/plans")
      .then((r) => setPlans(r.plans ?? []))
      .catch((e) => onAuthError(e))
  }, [loadUsers, loadGroups, onAuthError])

  const reload = React.useCallback(async () => {
    await Promise.all([loadUsers(), loadGroups()])
  }, [loadUsers, loadGroups])

  const actions = useUserActions(reload)

  const needle = React.useDeferredValue(query.trim().toLowerCase())
  const searched = React.useMemo(
    () =>
      users?.filter(
        (u) => !needle || [u.username, u.note, u.email].some((s) => s?.toLowerCase().includes(needle))
      ) ?? [],
    [users, needle]
  )
  const counts = React.useMemo(() => {
    const c = {} as Record<StatusFilter, number>
    for (const f of STATUS_FILTERS) c[f.value] = searched.filter((u) => matchStatus(u, f.value)).length
    return c
  }, [searched])
  const shown = React.useMemo(() => searched.filter((u) => matchStatus(u, filter)), [searched, filter])
  const filtered = !!needle || filter !== "all"

  const current = sheet?.mode === "view" ? (users?.find((u) => u.id === sheet.id) ?? null) : null
  // 用户被删掉（或刷新后不见了）时关掉详情
  React.useEffect(() => {
    if (sheet?.mode === "view" && users && !users.some((u) => u.id === sheet.id)) setSheet(null)
  }, [sheet, users])

  const open = (u: PanelUser, tab: UserTab = "overview") => setSheet({ mode: "view", id: u.id, tab })
  const create = () => setSheet({ mode: "create" })

  return (
    <Page>
      <PageHeader
        title="用户"
        description="订阅用户的流量额度、有效期和线路。"
        actions={
          <Button onClick={create}>
            <PlusIcon data-icon="inline-start" />
            添加用户
          </Button>
        }
      />

      {loadError && users === null ? (
        <LoadError message={loadError} onRetry={loadUsers} />
      ) : users !== null && users.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <UsersIcon />
            </EmptyMedia>
            <EmptyTitle>还没有用户</EmptyTitle>
            <EmptyDescription>添加用户并授权线路后，把订阅链接发给他就能用了。商店购买的用户也会出现在这里。</EmptyDescription>
          </EmptyHeader>
          <EmptyContent>
            <Button onClick={create}>
              <PlusIcon data-icon="inline-start" />
              添加用户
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
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder="搜索用户名、备注或邮箱"
                aria-label="搜索用户"
                autoComplete="off"
                spellCheck={false}
              />
            </InputGroup>
            <Select
              items={STATUS_FILTERS}
              value={filter}
              onValueChange={(v) => setFilter((v as StatusFilter | null) ?? "all")}
            >
              <SelectTrigger className="w-36" aria-label="按状态筛选">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {STATUS_FILTERS.map((f) => (
                  <SelectItem key={f.value} value={f.value}>
                    {f.label}
                    <span className="ml-auto pl-3 text-xs text-muted-foreground tabular-nums">{counts[f.value]}</span>
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            {users ? (
              <span className="text-sm text-muted-foreground tabular-nums" aria-live="polite">
                {filtered ? `${shown.length} / ${users.length} 个用户` : `共 ${users.length} 个用户`}
              </span>
            ) : null}
          </Toolbar>

          <TableFrame>
            {users === null ? (
              <div className="flex flex-col gap-3 p-4">
                {Array.from({ length: 6 }, (_, i) => (
                  <Skeleton key={i} className="h-9 w-full" />
                ))}
              </div>
            ) : shown.length === 0 ? (
              <Empty>
                <EmptyHeader>
                  <EmptyMedia variant="icon">
                    <SearchXIcon />
                  </EmptyMedia>
                  <EmptyTitle>没有匹配的用户</EmptyTitle>
                  <EmptyDescription>换个关键词，或者看看其他状态。</EmptyDescription>
                </EmptyHeader>
                <EmptyContent>
                  <Button
                    variant="outline"
                    onClick={() => {
                      setQuery("")
                      setFilter("all")
                    }}
                  >
                    清除筛选
                  </Button>
                </EmptyContent>
              </Empty>
            ) : (
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>用户</TableHead>
                    <TableHead>状态</TableHead>
                    <TableHead className="text-right">用量</TableHead>
                    <TableHead>到期</TableHead>
                    <TableHead className="hidden md:table-cell">最近在线</TableHead>
                    <TableHead className="w-12">
                      <span className="sr-only">操作</span>
                    </TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {shown.map((u) => (
                    <UserRow key={u.id} user={u} onOpen={open} actions={actions} />
                  ))}
                </TableBody>
              </Table>
            )}
          </TableFrame>
        </>
      )}

      <UserSheet
        state={sheet}
        user={current}
        groups={groups}
        groupsError={groupsError}
        plans={plans}
        lines={lines}
        linesLoading={linesLoading}
        linesError={linesError}
        actions={actions}
        onOpenChange={(o) => !o && setSheet(null)}
        onTab={(tab) => setSheet((s) => (s?.mode === "view" ? { ...s, tab } : s))}
        onRetryLines={() => {
          reloadLines()
          loadGroups()
        }}
        onChanged={reload}
        onCreated={async (u, password) => {
          await reload()
          setSheet({ mode: "view", id: u.id, tab: "overview", created: { password } })
        }}
      />
    </Page>
  )
}

function UserRow({
  user: u,
  onOpen,
  actions,
}: {
  user: PanelUser
  onOpen: (u: PanelUser, tab?: UserTab) => void
  actions: ReturnType<typeof useUserActions>
}) {
  const s = STATUS_META[u.effective_status]
  const exp = expiryLabel(u.expire_at)
  const limit = u.traffic_limit_bytes
  return (
    <TableRow>
      <TableCell className="max-w-56">
        <button
          type="button"
          className="max-w-full truncate text-left font-medium underline-offset-4 hover:underline focus-visible:underline focus-visible:outline-none"
          onClick={() => onOpen(u)}
        >
          {u.username}
        </button>
        {u.note ? (
          <div className="truncate text-sm text-muted-foreground" title={u.note}>
            {u.note}
          </div>
        ) : null}
      </TableCell>
      <TableCell>
        <StatusBadge tone={s.tone}>{s.label}</StatusBadge>
      </TableCell>
      <TableCell className="min-w-36">
        <div className="flex flex-col gap-1.5">
          <span className="text-right whitespace-nowrap tabular-nums">
            {formatBytes(u.used_bytes)}
            <span className="text-muted-foreground"> / {limit > 0 ? formatBytes(limit) : "不限"}</span>
          </span>
          <UsageBar used={u.used_bytes} limit={limit} />
        </div>
      </TableCell>
      <TableCell className="whitespace-nowrap">
        <div className={cn(TONE_TEXT[exp.tone])}>{exp.text}</div>
        {u.expire_at ? <div className="text-xs text-muted-foreground tabular-nums">{formatDate(u.expire_at)}</div> : null}
      </TableCell>
      <TableCell className="hidden whitespace-nowrap md:table-cell">
        {isOnline(u) ? (
          <StatusBadge tone="success" title={`${u.devices} 台设备 · ${u.connections} 个连接`}>
            在线 · {u.devices} 台设备
          </StatusBadge>
        ) : u.online_at ? (
          <span className="text-muted-foreground" title={formatDateTime(u.online_at)}>
            {formatRelative(u.online_at)}
          </span>
        ) : (
          <span className="text-muted-foreground">从未</span>
        )}
      </TableCell>
      <TableCell>
        <DropdownMenu>
          <DropdownMenuTrigger render={<Button variant="ghost" size="icon-sm" aria-label={`${u.username} 的更多操作`} />}>
            <MoreHorizontalIcon />
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="w-44">
            <DropdownMenuItem onClick={() => onOpen(u, "settings")}>
              <PencilIcon />
              编辑
            </DropdownMenuItem>
            <DropdownMenuItem onClick={() => actions.copySubLink(u)}>
              <CopyIcon />
              复制订阅链接
            </DropdownMenuItem>
            <DropdownMenuItem onClick={() => actions.resetTraffic(u)}>
              <RotateCcwIcon />
              重置流量
            </DropdownMenuItem>
            {u.status === "disabled" ? (
              <DropdownMenuItem onClick={() => actions.setStatus(u, "active")}>
                <PlayIcon />
                启用
              </DropdownMenuItem>
            ) : (
              <DropdownMenuItem onClick={() => actions.setStatus(u, "disabled")}>
                <BanIcon />
                停用
              </DropdownMenuItem>
            )}
            <DropdownMenuSeparator />
            <DropdownMenuItem variant="destructive" onClick={() => actions.remove(u)}>
              <Trash2Icon />
              删除
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </TableCell>
    </TableRow>
  )
}
