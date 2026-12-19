import * as React from "react"
import { CopyPlusIcon, EyeIcon, EyeOffIcon, MoreHorizontalIcon, PackageIcon, PencilIcon, PlusIcon, RotateCwIcon, Trash2Icon } from "lucide-react"
import { toast } from "sonner"

import { useConfirm } from "@/components/confirm"
import { LoadError } from "@/components/load-error"
import { Page, PageHeader, TableFrame } from "@/components/page"
import { type Order, type Plan, type StripePrice, formatMoney, planKind, planStatus, resetLabel, stockRemaining } from "@/components/plans/model"
import { OrdersPanel } from "@/components/plans/orders-panel"
import { PlanSheet, type PlanSheetState, type PricesState } from "@/components/plans/plan-sheet"
import { ShopSettingsPanel } from "@/components/plans/shop-settings-panel"
import { errorMessage, useHashTab } from "@/components/settings/use-load"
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
import { Skeleton } from "@/components/ui/skeleton"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import { formatBytes } from "@/lib/format"
import type { UserGroup, UserGroupsResponse, UsersResponse } from "@/lib/types"

const TABS = ["plans", "orders", "shop"] as const
type Tab = (typeof TABS)[number]

/** 待付款订单、仍在续费的订阅订单：之后要按套餐开通，后端不让删这样的套餐（与 billing.rs 的判断相同）。 */
function busyOrders(orders: Order[] | null, planId: string) {
  return (orders ?? []).filter((o) => o.plan_id === planId && (o.status === "pending" || (o.status === "paid" && !!o.stripe_subscription_id))).length
}

const BUSY_ERROR = /pending orders or active subscriptions/

/** 改上下架时要把整个套餐发回去（后端缺的字段按零值存）；不发已售数量，后端沿用原值。 */
function planBody(p: Plan) {
  return {
    name: p.name,
    description: p.description,
    type: p.type,
    price_cents: p.price_cents,
    currency: p.currency,
    stripe_price_id: p.stripe_price_id,
    traffic_limit: p.traffic_limit,
    duration_days: p.duration_days,
    data_limit_reset_strategy: p.data_limit_reset_strategy,
    user_group_ids: p.user_group_ids,
    sort_order: p.sort_order,
    enabled: p.enabled,
    stock_limit: p.stock_limit,
  }
}

export default function PlansPage() {
  const onAuthError = useAuthErrorHandler()
  const confirm = useConfirm()
  const [tab, setTab] = useHashTab(TABS, "plans")
  const [plans, setPlans] = React.useState<Plan[] | null>(null)
  const [plansError, setPlansError] = React.useState<string | null>(null)
  const [groups, setGroups] = React.useState<UserGroup[]>([])
  const [orders, setOrders] = React.useState<Order[] | null>(null)
  const [ordersError, setOrdersError] = React.useState<string | null>(null)
  const [usernames, setUsernames] = React.useState<Map<string, string>>(new Map())
  const [editing, setEditing] = React.useState<PlanSheetState>(null)
  const [prices, setPrices] = React.useState<PricesState>({ status: "idle" })

  const loadPlans = React.useCallback(async () => {
    try {
      const [p, g] = await Promise.all([api.get<{ plans: Plan[] }>("/plans"), api.get<UserGroupsResponse>("/user-groups")])
      setPlans(p.plans)
      setGroups(g.user_groups)
      setPlansError(null)
    } catch (e) {
      if (!onAuthError(e)) setPlansError(errorMessage(e, "加载失败"))
    }
  }, [onAuthError])

  const loadOrders = React.useCallback(async () => {
    try {
      const r = await api.get<{ orders: Order[] }>("/orders")
      setOrders(r.orders)
      setOrdersError(null)
    } catch (e) {
      if (!onAuthError(e)) setOrdersError(errorMessage(e, "加载失败"))
    }
    // 用户名只是锦上添花：拿不到就显示邮箱
    try {
      const u = await api.get<UsersResponse>("/users")
      setUsernames(new Map(u.users.map((x) => [x.id, x.username])))
    } catch (e) {
      onAuthError(e)
    }
  }, [onAuthError])

  const loadPrices = React.useCallback(async () => {
    setPrices({ status: "loading" })
    try {
      const r = await api.get<{ prices: StripePrice[] }>("/settings/stripe/prices")
      setPrices({ status: "ready", prices: r.prices ?? [] })
    } catch (e) {
      if (onAuthError(e)) return
      const message = errorMessage(e, "读取失败")
      setPrices({ status: "error", message, notConfigured: /not configured/i.test(message) })
    }
  }, [onAuthError])

  React.useEffect(() => {
    loadPlans()
    loadOrders()
  }, [loadPlans, loadOrders])

  async function putEnabled(p: Plan, enabled: boolean) {
    await api.put(`/plans/${p.id}`, { ...planBody(p), enabled })
    toast.success(enabled ? `「${p.name}」已上架` : `「${p.name}」已下架`)
    await loadPlans()
  }

  async function setEnabled(p: Plan, enabled: boolean) {
    try {
      await putEnabled(p, enabled)
    } catch (e) {
      if (!onAuthError(e)) toast.error(errorMessage(e, "保存失败"))
    }
  }

  /** 有待付款订单或在续费的订阅时不能删，只能下架。 */
  function cannotDelete(p: Plan, n: number) {
    const why = `还有 ${n} 笔待付款订单或在续费的订阅用着它`
    if (!p.enabled) {
      toast.error(`「${p.name}」现在不能删除`, { description: `${why}。它已经下架，商店不会再卖。` })
      return
    }
    confirm({
      title: `「${p.name}」现在不能删除`,
      description: `${why}，删了它们就开通不了。可以改为下架：商店不再显示，已买的用户不受影响。`,
      confirmText: "改为下架",
      onConfirm: () => putEnabled(p, false),
    })
  }

  function remove(p: Plan) {
    const n = busyOrders(orders, p.id)
    if (n > 0) return cannotDelete(p, n)
    confirm({
      title: `删除套餐「${p.name}」？`,
      description: "已开通的用户不受影响，订单记录会保留。只想停售的话，下架就行。",
      confirmText: "删除套餐",
      destructive: true,
      onConfirm: async () => {
        try {
          await api.del(`/plans/${p.id}`)
        } catch (e) {
          // 本页的订单列表可能是旧的，以后端为准
          if (e instanceof Error && BUSY_ERROR.test(e.message)) {
            toast.error(`「${p.name}」现在不能删除`, {
              description: `还有待付款订单或在续费的订阅用着它。${p.enabled ? "可以改为下架：商店不再显示，已买的用户不受影响。" : "它已经下架，商店不会再卖。"}`,
              action: p.enabled ? { label: "改为下架", onClick: () => setEnabled(p, false) } : undefined,
            })
            loadOrders()
            return
          }
          throw e
        }
        toast.success(`已删除「${p.name}」`)
        await loadPlans()
      },
    })
  }

  const nextSort = plans?.length ? Math.max(...plans.map((p) => p.sort_order)) + 1 : 1
  const newPlan = () => setEditing({ plan: null, template: null })

  return (
    <Page>
      <PageHeader
        title="套餐与订单"
        description="商店里卖的套餐、用户的订单，以及收款设置。"
        actions={
          tab === "plans" ? (
            <Button onClick={newPlan}>
              <PlusIcon data-icon="inline-start" />
              新建套餐
            </Button>
          ) : tab === "orders" ? (
            <Button variant="outline" onClick={loadOrders}>
              <RotateCwIcon data-icon="inline-start" />
              刷新
            </Button>
          ) : null
        }
      />

      <Tabs value={tab} onValueChange={(v) => setTab(v as Tab)} className="gap-4">
        <TabsList>
          <TabsTrigger value="plans">套餐{plans ? ` ${plans.length}` : ""}</TabsTrigger>
          <TabsTrigger value="orders">订单</TabsTrigger>
          <TabsTrigger value="shop">商店设置</TabsTrigger>
        </TabsList>

        <TabsContent value="plans">
          {plansError && plans === null ? (
            <LoadError message={plansError} onRetry={loadPlans} />
          ) : plans === null ? (
            <TableFrame>
              <div className="flex flex-col gap-3 p-4">
                {Array.from({ length: 4 }, (_, i) => (
                  <Skeleton key={i} className="h-8 w-full" />
                ))}
              </div>
            </TableFrame>
          ) : plans.length === 0 ? (
            <Empty className="border">
              <EmptyHeader>
                <EmptyMedia variant="icon">
                  <PackageIcon />
                </EmptyMedia>
                <EmptyTitle>还没有套餐</EmptyTitle>
                <EmptyDescription>定好价格、流量和时长，上架后用户就能在商店购买。</EmptyDescription>
              </EmptyHeader>
              <EmptyContent>
                <Button onClick={newPlan}>
                  <PlusIcon data-icon="inline-start" />
                  新建套餐
                </Button>
              </EmptyContent>
            </Empty>
          ) : (
            <TableFrame>
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>名称</TableHead>
                    <TableHead className="text-right">价格</TableHead>
                    <TableHead className="text-right">流量</TableHead>
                    <TableHead className="text-right">时长</TableHead>
                    <TableHead className="hidden text-right md:table-cell">库存</TableHead>
                    <TableHead>状态</TableHead>
                    <TableHead className="w-12">
                      <span className="sr-only">操作</span>
                    </TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {plans.map((p) => (
                    <PlanRow
                      key={p.id}
                      plan={p}
                      onEdit={() => setEditing({ plan: p, template: null })}
                      onDuplicate={() => setEditing({ plan: null, template: p })}
                      onToggle={() => setEnabled(p, !p.enabled)}
                      onDelete={() => remove(p)}
                    />
                  ))}
                </TableBody>
              </Table>
            </TableFrame>
          )}
        </TabsContent>

        <TabsContent value="orders">
          <OrdersPanel orders={orders} error={ordersError} plans={plans ?? []} usernames={usernames} onRetry={loadOrders} />
        </TabsContent>

        <TabsContent value="shop">
          <ShopSettingsPanel onStripeSaved={() => setPrices({ status: "idle" })} />
        </TabsContent>
      </Tabs>

      <PlanSheet
        state={editing}
        groups={groups}
        prices={prices}
        onLoadPrices={loadPrices}
        nextSort={nextSort}
        onOpenChange={(open) => !open && setEditing(null)}
        onSaved={async () => {
          setEditing(null)
          await loadPlans()
        }}
        onGoShopSettings={() => {
          setEditing(null)
          setTab("shop")
        }}
      />
    </Page>
  )
}

function PlanRow({
  plan: p,
  onEdit,
  onDuplicate,
  onToggle,
  onDelete,
}: {
  plan: Plan
  onEdit: () => void
  onDuplicate: () => void
  onToggle: () => void
  onDelete: () => void
}) {
  const st = planStatus(p)
  const left = stockRemaining(p)
  return (
    <TableRow>
      <TableCell className="max-w-72">
        <button
          type="button"
          className="text-left font-medium underline-offset-4 hover:underline focus-visible:underline focus-visible:outline-none"
          onClick={onEdit}
        >
          {p.name}
        </button>
        {p.description ? <div className="truncate text-sm text-muted-foreground">{p.description}</div> : null}
      </TableCell>
      <TableCell className="text-right">
        <div className="tabular-nums">{formatMoney(p.price_cents, p.currency)}</div>
        <div className="text-sm text-muted-foreground">{planKind(p) === "subscription" ? "订阅" : "一次性"}</div>
      </TableCell>
      <TableCell className="text-right">
        <div className="tabular-nums">{p.traffic_limit > 0 ? formatBytes(p.traffic_limit) : "不限"}</div>
        {p.data_limit_reset_strategy && p.data_limit_reset_strategy !== "no_reset" ? (
          <div className="text-sm text-muted-foreground">{resetLabel(p.data_limit_reset_strategy)}重置</div>
        ) : null}
      </TableCell>
      <TableCell className="text-right tabular-nums">{p.duration_days > 0 ? `${p.duration_days} 天` : "永久"}</TableCell>
      <TableCell className="hidden text-right tabular-nums md:table-cell">
        {left === null ? (
          <span className="text-muted-foreground">不限{p.stock_sold > 0 ? `（已售 ${p.stock_sold}）` : ""}</span>
        ) : (
          <span title={`限量 ${p.stock_limit}，已售 ${p.stock_sold}`}>
            剩 {Math.max(left, 0)} / {p.stock_limit}
          </span>
        )}
      </TableCell>
      <TableCell>
        <StatusBadge tone={st.tone} title={st.hint}>
          {st.text}
        </StatusBadge>
      </TableCell>
      <TableCell>
        <DropdownMenu>
          <DropdownMenuTrigger render={<Button variant="ghost" size="icon-sm" aria-label={`${p.name} 的更多操作`} />}>
            <MoreHorizontalIcon />
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="w-44">
            <DropdownMenuItem onClick={onEdit}>
              <PencilIcon />
              编辑
            </DropdownMenuItem>
            <DropdownMenuItem onClick={onToggle}>
              {p.enabled ? <EyeOffIcon /> : <EyeIcon />}
              {p.enabled ? "下架" : "上架"}
            </DropdownMenuItem>
            <DropdownMenuItem onClick={onDuplicate}>
              <CopyPlusIcon />
              以此为模板新建
            </DropdownMenuItem>
            <DropdownMenuSeparator />
            <DropdownMenuItem variant="destructive" onClick={onDelete}>
              <Trash2Icon />
              删除
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </TableCell>
    </TableRow>
  )
}
