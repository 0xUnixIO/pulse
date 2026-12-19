import * as React from "react"
import { CopyIcon, ExternalLinkIcon, MoreHorizontalIcon, ReceiptTextIcon, SearchIcon } from "lucide-react"
import { toast } from "sonner"

import { LoadError } from "@/components/load-error"
import { TableFrame, Toolbar } from "@/components/page"
import { StatusBadge } from "@/components/status-badge"
import { Button } from "@/components/ui/button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty"
import { InputGroup, InputGroupAddon, InputGroupInput } from "@/components/ui/input-group"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Skeleton } from "@/components/ui/skeleton"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { copyText } from "@/lib/clipboard"
import { formatDateTime, formatRelative } from "@/lib/format"

import { formatMoney, type Order, orderStatus, placeholderUsername, type Plan, sumByCurrency } from "./model"

const PAGE = 100

const STATUS_ITEMS = [
  { label: "全部状态", value: "all" },
  { label: "已付款", value: "paid" },
  { label: "待付款", value: "pending" },
  { label: "已过期", value: "expired" },
  { label: "失败或已结束", value: "failed" },
]

function matchStatus(o: Order, f: string) {
  return f === "all" || o.status === f
}

export function OrdersPanel({
  orders,
  error,
  plans,
  usernames,
  onRetry,
}: {
  orders: Order[] | null
  error: string | null
  plans: Plan[]
  usernames: Map<string, string>
  onRetry: () => void
}) {
  const [query, setQuery] = React.useState("")
  const [status, setStatus] = React.useState("all")
  const [planId, setPlanId] = React.useState("all")
  const [shown, setShown] = React.useState(PAGE)

  const planNames = React.useMemo(() => new Map(plans.map((p) => [p.id, p.name])), [plans])
  const planItems = React.useMemo(() => {
    // 筛选里也列出订单里出现过、但已删除的套餐
    const ids = new Set(orders?.map((o) => o.plan_id).filter(Boolean))
    const items = [{ label: "全部套餐", value: "all" }, ...plans.map((p) => ({ label: p.name, value: p.id }))]
    if ([...ids].some((id) => !planNames.has(id))) items.push({ label: "已删除的套餐", value: "deleted" })
    return items
  }, [orders, plans, planNames])

  const filtered = React.useMemo(() => {
    const q = query.trim().toLowerCase()
    return (orders ?? []).filter((o) => {
      if (!matchStatus(o, status)) return false
      if (planId === "deleted" ? planNames.has(o.plan_id) : planId !== "all" && o.plan_id !== planId) return false
      if (!q) return true
      const name = usernames.get(o.user_id) ?? ""
      return [o.email, name, o.id, o.stripe_session_id, o.stripe_subscription_id, o.stripe_customer_id].some((s) => s.toLowerCase().includes(q))
    })
  }, [orders, query, status, planId, planNames, usernames])

  React.useEffect(() => setShown(PAGE), [query, status, planId])

  if (error && orders === null) return <LoadError message={error} onRetry={onRetry} />

  const paid = filtered.filter((o) => o.status === "paid")
  const filtering = !!query.trim() || status !== "all" || planId !== "all"

  return (
    <div className="flex flex-col gap-4">
      <Toolbar>
        <InputGroup className="w-full sm:w-64">
          <InputGroupAddon>
            <SearchIcon />
          </InputGroupAddon>
          <InputGroupInput
            type="search"
            aria-label="搜索订单"
            placeholder="用户、邮箱或订单号"
            autoComplete="off"
            spellCheck={false}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
        </InputGroup>
        <Select items={STATUS_ITEMS} value={status} onValueChange={(v) => setStatus((v as string | null) ?? "all")}>
          <SelectTrigger aria-label="按状态筛选" className="w-36">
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
        <Select items={planItems} value={planId} onValueChange={(v) => setPlanId((v as string | null) ?? "all")}>
          <SelectTrigger aria-label="按套餐筛选" className="w-40">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {planItems.map((i) => (
              <SelectItem key={i.value} value={i.value}>
                {i.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {orders ? (
          <p className="text-sm text-muted-foreground sm:ml-auto" aria-live="polite">
            {filtered.length} 笔 · 已付款 {paid.length} 笔，共 <span className="tabular-nums text-foreground">{sumByCurrency(paid)}</span>
          </p>
        ) : null}
      </Toolbar>

      {orders === null ? (
        <TableFrame>
          <div className="flex flex-col gap-3 p-4">
            {Array.from({ length: 5 }, (_, i) => (
              <Skeleton key={i} className="h-8 w-full" />
            ))}
          </div>
        </TableFrame>
      ) : filtered.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <ReceiptTextIcon />
            </EmptyMedia>
            <EmptyTitle>{filtering ? "没有符合条件的订单" : "还没有订单"}</EmptyTitle>
            <EmptyDescription>{filtering ? "换个关键词或筛选条件试试。" : "用户在商店下单后会出现在这里。"}</EmptyDescription>
          </EmptyHeader>
        </Empty>
      ) : (
        <>
          <TableFrame>
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>用户</TableHead>
                  <TableHead>套餐</TableHead>
                  <TableHead className="text-right">金额</TableHead>
                  <TableHead>状态</TableHead>
                  <TableHead className="hidden md:table-cell">下单时间</TableHead>
                  <TableHead className="hidden lg:table-cell">付款时间</TableHead>
                  <TableHead className="w-12">
                    <span className="sr-only">操作</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {filtered.slice(0, shown).map((o) => (
                  <OrderRow key={o.id} order={o} username={usernames.get(o.user_id)} planName={planNames.get(o.plan_id)} />
                ))}
              </TableBody>
            </Table>
          </TableFrame>
          {filtered.length > shown ? (
            <div className="flex justify-center">
              <Button variant="outline" onClick={() => setShown((n) => n + PAGE)}>
                再显示 {Math.min(PAGE, filtered.length - shown)} 笔（还有 {filtered.length - shown} 笔）
              </Button>
            </div>
          ) : null}
        </>
      )}
    </div>
  )
}

function OrderRow({ order: o, username, planName }: { order: Order; username?: string; planName?: string }) {
  const st = orderStatus(o)
  const planned = placeholderUsername(o.email)
  const realEmail = planned ? "" : o.email
  const who = username || planned || realEmail || "—"
  const copy = async (value: string, what: string) => {
    try {
      await copyText(value)
      toast.success(`已复制${what}`)
    } catch {
      toast.error("复制失败，请手动选择复制")
    }
  }
  return (
    <TableRow>
      <TableCell className="max-w-56">
        <div className="truncate font-medium">{who}</div>
        {username && realEmail && realEmail !== username ? <div className="truncate text-sm text-muted-foreground">{realEmail}</div> : null}
        {!username && !o.user_id && planned ? <div className="text-sm text-muted-foreground">新用户，未开户</div> : null}
      </TableCell>
      <TableCell>
        <span className={planName ? undefined : "text-muted-foreground"}>{planName ?? "已删除的套餐"}</span>
        {o.quantity > 1 ? <span className="text-muted-foreground"> × {o.quantity}</span> : null}
        <div className="text-sm text-muted-foreground">{o.stripe_subscription_id ? "订阅" : "一次性"}</div>
      </TableCell>
      <TableCell className="text-right tabular-nums">{formatMoney(o.amount_cents, o.currency)}</TableCell>
      <TableCell>
        <StatusBadge tone={st.tone} title={st.hint}>
          {st.text}
        </StatusBadge>
      </TableCell>
      <TableCell className="hidden text-muted-foreground md:table-cell" title={formatDateTime(o.created_at)}>
        {formatRelative(o.created_at)}
      </TableCell>
      <TableCell className="hidden text-muted-foreground lg:table-cell" title={o.paid_at ? formatDateTime(o.paid_at) : undefined}>
        {o.paid_at ? formatDateTime(o.paid_at) : "—"}
      </TableCell>
      <TableCell>
        <DropdownMenu>
          <DropdownMenuTrigger render={<Button variant="ghost" size="icon-sm" aria-label={`${who} 的订单的更多操作`} />}>
            <MoreHorizontalIcon />
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="w-52">
            <DropdownMenuItem onClick={() => copy(o.id, "订单号")}>
              <CopyIcon />
              复制订单号
            </DropdownMenuItem>
            {realEmail ? (
              <DropdownMenuItem onClick={() => copy(realEmail, "邮箱")}>
                <CopyIcon />
                复制邮箱
              </DropdownMenuItem>
            ) : null}
            {o.stripe_session_id ? (
              <DropdownMenuItem onClick={() => copy(o.stripe_session_id, " Stripe 结账会话 ID")}>
                <CopyIcon />
                复制 Stripe 结账会话 ID
              </DropdownMenuItem>
            ) : null}
            {o.stripe_subscription_id ? (
              <>
                <DropdownMenuSeparator />
                <DropdownMenuItem
                  onClick={() => window.open(`https://dashboard.stripe.com/subscriptions/${encodeURIComponent(o.stripe_subscription_id)}`, "_blank", "noopener")}
                >
                  <ExternalLinkIcon />
                  在 Stripe 查看订阅
                </DropdownMenuItem>
              </>
            ) : null}
          </DropdownMenuContent>
        </DropdownMenu>
      </TableCell>
    </TableRow>
  )
}
