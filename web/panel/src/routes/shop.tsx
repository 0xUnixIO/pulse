import * as React from "react"
import { CalendarDaysIcon, GaugeIcon, PackageIcon, ShoppingBagIcon, UserRoundIcon } from "lucide-react"

import { LoadError } from "@/components/load-error"
import { PageHeader } from "@/components/page"
import { portalApi } from "@/components/portal/api"
import { Notice, PublicShell, TOUCH } from "@/components/portal/public-shell"
import { RequestError, request } from "@/components/portal/request"
import { useResource } from "@/components/portal/use-resource"
import { CheckoutDialog, type RenewAccount } from "@/components/shop/checkout-dialog"
import { type ShopPlan, durationText, formatPrice, isSubscription, stockLeft, trafficText } from "@/components/shop/plans"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Card, CardAction, CardContent, CardDescription, CardFooter, CardHeader, CardTitle } from "@/components/ui/card"
import { Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty"
import { Item, ItemActions, ItemContent, ItemDescription, ItemMedia, ItemTitle } from "@/components/ui/item"
import { Skeleton } from "@/components/ui/skeleton"
import { formatBytes, formatDate } from "@/lib/format"

/** 从个人主页点“续费”进来时带着 ?sub_token=<订阅令牌>。 */
function tokenFromUrl() {
  return new URLSearchParams(window.location.search).get("sub_token")?.trim() ?? ""
}

export default function ShopPage() {
  const [token] = React.useState(tokenFromUrl)
  const shop = useResource(() => request<{ plans: ShopPlan[] | null; renewal_only: boolean }>("/shop/plans"), "plans")
  // 先确认续费的是哪个账户，用户付钱前能看到
  const account = useResource(() => (token ? portalApi(token).info() : Promise.resolve(null)), token)
  const [selected, setSelected] = React.useState<ShopPlan | null>(null)

  const plans = shop.data?.plans ?? []
  const renewalOnly = !!shop.data?.renewal_only
  const accountInvalid = account.error instanceof RequestError && account.error.status === 404
  const renewTo: RenewAccount | null = token && account.data ? { token, username: account.data.username } : null

  return (
    <PublicShell
      actions={
        renewTo ? (
          <Button variant="ghost" size="sm" className={TOUCH} nativeButton={false} render={<a href={`/user/${encodeURIComponent(token)}`} />}>
            我的账户
          </Button>
        ) : (
          <Button variant="ghost" size="sm" className={TOUCH} nativeButton={false} render={<a href="/user" />}>
            登录
          </Button>
        )
      }
    >
      <PageHeader
        title={renewTo ? "续费" : "选购套餐"}
        description={renewTo ? "选一个套餐，付款后自动加到你的账户上。" : "选一个套餐，付款后马上开通。"}
      />

      {token && !account.data && !account.error ? <Skeleton className="h-16 w-full" /> : null}
      {renewTo && account.data ? (
        <Item variant="outline" className="bg-card">
          <ItemMedia variant="icon">
            <UserRoundIcon />
          </ItemMedia>
          <ItemContent>
            <ItemTitle>续费到 {renewTo.username}</ItemTitle>
            <ItemDescription>
              {account.data.expire_at ? `到期 ${formatDate(account.data.expire_at)}` : "长期有效"}
              {account.data.data_limit > 0
                ? ` · 剩余 ${formatBytes(Math.max(0, account.data.data_limit - account.data.upload_bytes - account.data.download_bytes))}`
                : ""}
            </ItemDescription>
          </ItemContent>
          {!renewalOnly ? (
            <ItemActions>
              <Button variant="ghost" size="sm" className={TOUCH} nativeButton={false} render={<a href="/shop" />}>
                改买新账户
              </Button>
            </ItemActions>
          ) : null}
        </Item>
      ) : null}
      {accountInvalid ? (
        <Notice tone="warning" title="续费链接无效">
          找不到对应的账户，链接可能已经更换过。请回到个人主页重新点“续费”，或在下单时粘贴新的订阅链接。
        </Notice>
      ) : null}
      {renewalOnly && !renewTo ? (
        <Notice tone="warning" title="目前只开放老用户续费">
          暂停新用户购买。老用户请从个人主页点“续费”进来，或在下单时粘贴你的订阅链接。
        </Notice>
      ) : null}

      {shop.error && !shop.data ? (
        <LoadError title="商店暂时打不开" message={shop.error.message} onRetry={shop.reload} />
      ) : !shop.data ? (
        <div className="grid gap-4 sm:grid-cols-2">
          {Array.from({ length: 4 }, (_, i) => (
            <Skeleton key={i} className="h-56 w-full rounded-xl" />
          ))}
        </div>
      ) : plans.length === 0 ? (
        <Empty className="border bg-card">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <ShoppingBagIcon />
            </EmptyMedia>
            <EmptyTitle>暂时没有可买的套餐</EmptyTitle>
            <EmptyDescription>请稍后再来看看。</EmptyDescription>
          </EmptyHeader>
        </Empty>
      ) : (
        <ul className="grid gap-4 sm:grid-cols-2" aria-label="套餐">
          {plans.map((p) => (
            <li key={p.id} className="flex">
              <PlanCard plan={p} renewing={!!renewTo || renewalOnly} onChoose={() => setSelected(p)} />
            </li>
          ))}
        </ul>
      )}

      <p className="text-center text-xs text-muted-foreground">付款由 Stripe 处理，本站不保存你的卡号。</p>

      <CheckoutDialog
        plan={selected}
        onOpenChange={(o) => !o && setSelected(null)}
        renewalOnly={renewalOnly}
        account={renewTo}
        onStockChanged={shop.reload}
      />
    </PublicShell>
  )
}

function PlanCard({ plan, renewing, onChoose }: { plan: ShopPlan; renewing: boolean; onChoose: () => void }) {
  const left = stockLeft(plan)
  const soldOut = left === 0
  const sub = isSubscription(plan)
  return (
    <Card className="w-full">
      <CardHeader>
        <CardTitle className="text-lg font-semibold">{plan.name}</CardTitle>
        {plan.description ? <CardDescription className="text-pretty">{plan.description}</CardDescription> : null}
        {sub ? (
          <CardAction>
            <Badge variant="secondary">自动续费</Badge>
          </CardAction>
        ) : null}
      </CardHeader>
      <CardContent className="flex flex-1 flex-col gap-4">
        <p>
          <span className="text-3xl font-semibold tracking-tight">{formatPrice(plan.price_cents, plan.currency)}</span>
          {sub && plan.duration_days > 0 ? <span className="ml-1 text-sm text-muted-foreground">/ {plan.duration_days} 天</span> : null}
        </p>
        <ul className="flex flex-col gap-2 text-sm">
          <li className="flex items-center gap-2">
            <GaugeIcon className="size-4 shrink-0 text-muted-foreground" aria-hidden />
            {trafficText(plan.traffic_limit)}
          </li>
          <li className="flex items-center gap-2">
            <CalendarDaysIcon className="size-4 shrink-0 text-muted-foreground" aria-hidden />
            {plan.duration_days > 0 ? `有效期 ${durationText(plan.duration_days)}` : "长期有效"}
          </li>
          {left != null ? (
            <li className="flex items-center gap-2">
              <PackageIcon className="size-4 shrink-0 text-muted-foreground" aria-hidden />
              {soldOut ? <span className="text-destructive">已售罄</span> : left <= 5 ? <span className="text-warning">仅剩 {left} 份</span> : `剩余 ${left} 份`}
            </li>
          ) : null}
          {sub ? <li className="text-xs text-muted-foreground">到期时自动扣款续期。</li> : null}
        </ul>
      </CardContent>
      <CardFooter>
        <Button className="h-10 w-full" disabled={soldOut} onClick={onChoose} aria-label={soldOut ? `${plan.name} 已售罄` : `${renewing ? "续费" : "购买"} ${plan.name}`}>
          {soldOut ? "已售罄" : renewing ? "续费" : "购买"}
        </Button>
      </CardFooter>
    </Card>
  )
}
