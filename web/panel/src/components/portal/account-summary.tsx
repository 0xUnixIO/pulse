import { CalendarClockIcon, RotateCcwIcon } from "lucide-react"

import { CopyButton } from "@/components/copy-button"
import { StatusBadge, type Tone } from "@/components/status-badge"
import { Button } from "@/components/ui/button"
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { Input } from "@/components/ui/input"
import { Progress } from "@/components/ui/progress"
import { Skeleton } from "@/components/ui/skeleton"
import { daysUntil, expiryLabel, formatBytes, formatDate } from "@/lib/format"
import { cn } from "@/lib/utils"

import { CLIENT_LINKS, nextPeriodBlocker, type PortalInfo } from "./api"
import { Notice, TOUCH } from "./public-shell"

/** 账户状态：停用 > 过期 > 流量用完 > 快到期 > 流量快用完 > 正常。 */
function accountState(info: PortalInfo, pct: number, days: number | null): { label: string; tone: Tone } {
  if (info.status === "disabled") return { label: "已停用", tone: "muted" }
  if (info.status === "expired") return { label: "已过期", tone: "destructive" }
  if (info.status === "limited") return { label: "流量已用完", tone: "destructive" }
  if (days != null && days <= 7) return { label: "即将到期", tone: "warning" }
  if (pct >= 90) return { label: "流量快用完", tone: "warning" }
  return { label: "正常", tone: "success" }
}

export function AccountSummary({
  info,
  subUrl,
  renewHref,
  onStartNextPeriod,
  onContactSupport,
  onOpenSettings,
}: {
  info: PortalInfo
  subUrl: string
  renewHref: string
  onStartNextPeriod: () => void
  onContactSupport: () => void
  onOpenSettings: () => void
}) {
  const used = info.upload_bytes + info.download_bytes
  const limit = info.data_limit
  const unlimited = limit <= 0
  const remaining = Math.max(0, limit - used)
  const pct = unlimited ? 0 : Math.min(100, (used / limit) * 100)
  const days = daysUntil(info.expire_at)
  const state = accountState(info, pct, days)
  const expiry = expiryLabel(info.expire_at, "长期有效")
  const resetDays = daysUntil(info.next_traffic_reset_at)
  const queued = info.queued_periods > 0
  // 写完整类名，Tailwind 才能扫描到
  const meterClass =
    pct >= 100 ? "[&_[data-slot=progress-indicator]]:bg-destructive" : pct >= 80 ? "[&_[data-slot=progress-indicator]]:bg-warning" : ""

  return (
    <Card>
      <CardHeader>
        <CardTitle className="min-w-0 truncate text-lg font-semibold">{info.username}</CardTitle>
        <CardDescription>{info.plan_name ? `当前套餐：${info.plan_name}` : "我的账户"}</CardDescription>
        <CardAction>
          <StatusBadge tone={state.tone}>{state.label}</StatusBadge>
        </CardAction>
      </CardHeader>
      <CardContent className="flex flex-col gap-5">
        <section aria-label="流量" className="flex flex-col gap-2">
          {unlimited ? (
            <>
              <p className="text-sm text-muted-foreground">本期已用</p>
              <p className="text-3xl font-semibold tracking-tight">{formatBytes(used)}</p>
              <p className="text-sm text-muted-foreground">不限流量</p>
            </>
          ) : (
            <>
              <div className="flex items-end justify-between gap-3">
                <div>
                  <p className="text-sm text-muted-foreground">剩余流量</p>
                  <p className="text-3xl font-semibold tracking-tight">{formatBytes(remaining)}</p>
                </div>
                <p className="pb-1 text-sm text-muted-foreground">已用 {Math.floor(pct)}%</p>
              </div>
              <Progress
                value={Math.floor(pct)}
                aria-label="本期已用流量"
                className={cn("[&_[data-slot=progress-track]]:h-2", meterClass)}
              />
              <p className="text-sm text-muted-foreground">
                已用 {formatBytes(used)}，共 {formatBytes(limit)}
              </p>
            </>
          )}
        </section>

        <dl className="grid grid-cols-2 gap-3">
          <div className="rounded-lg border bg-muted/30 p-3">
            <dt className="flex items-center gap-1.5 text-xs text-muted-foreground">
              <CalendarClockIcon className="size-3.5" aria-hidden />
              到期时间
            </dt>
            <dd className="mt-1 font-medium">{info.expire_at ? formatDate(info.expire_at) : "长期有效"}</dd>
            {info.expire_at ? (
              <dd className="mt-0.5">
                <StatusBadge tone={expiry.tone} className="text-xs">
                  {expiry.text}
                </StatusBadge>
              </dd>
            ) : null}
          </div>
          <div className="rounded-lg border bg-muted/30 p-3">
            <dt className="flex items-center gap-1.5 text-xs text-muted-foreground">
              <RotateCcwIcon className="size-3.5" aria-hidden />
              {queued ? "下一期" : "流量重置"}
            </dt>
            {queued ? (
              <>
                <dd className="mt-1 font-medium">{info.period_end ? formatDate(info.period_end) : "本期流量用完后"}</dd>
                <dd className="mt-0.5 text-xs text-muted-foreground">
                  还有 {info.queued_periods} 期待开始，共 {info.queued_bytes > 0 ? formatBytes(info.queued_bytes) : "不限流量"}
                </dd>
                <dd className="mt-0.5 text-xs text-muted-foreground">
                  {info.auto_traffic_reset ? (
                    "流量提前用完会自动开始"
                  ) : (
                    <>
                      流量提前用完要手动开始，或
                      <button type="button" className="text-foreground underline underline-offset-4" onClick={onOpenSettings}>
                        开启自动开始
                      </button>
                    </>
                  )}
                </dd>
              </>
            ) : info.next_traffic_reset_at ? (
              <>
                <dd className="mt-1 font-medium">{formatDate(info.next_traffic_reset_at)}</dd>
                <dd className="mt-0.5 text-xs text-muted-foreground">
                  {resetDays != null && resetDays > 0 ? `${resetDays} 天后已用流量清零` : "即将清零已用流量"}
                </dd>
              </>
            ) : unlimited ? (
              <dd className="mt-1 font-medium">不限流量，无需重置</dd>
            ) : (
              <>
                <dd className="mt-1 font-medium">不自动重置</dd>
                <dd className="mt-0.5 text-xs text-muted-foreground">用完后需续费</dd>
              </>
            )}
          </div>
        </dl>

        <StateNotice
          info={info}
          pct={pct}
          days={days}
          remaining={remaining}
          renewHref={renewHref}
          onStartNextPeriod={onStartNextPeriod}
          onContactSupport={onContactSupport}
        />

        <section aria-labelledby="sub-heading" className="flex flex-col gap-2">
          <h2 id="sub-heading" className="text-sm font-medium">
            订阅链接
          </h2>
          <Input
            readOnly
            value={subUrl}
            aria-label="订阅链接"
            className="font-mono text-xs md:text-xs"
            onFocus={(e) => e.currentTarget.select()}
          />
          <CopyButton value={subUrl} variant="default" size="lg" className="h-11 w-full text-base">
            复制订阅链接
          </CopyButton>
          <p className="text-xs text-pretty text-muted-foreground">在客户端里选“从链接导入”或“添加订阅”，粘贴即可。这个链接相当于密码，不要发给别人。</p>
          <div className="mt-1 flex flex-col gap-2 rounded-lg border border-dashed p-3">
            <p className="text-xs text-muted-foreground">用 Clash、Surge 或 sing-box？复制对应的专用链接：</p>
            <div className="grid grid-cols-3 gap-2">
              {CLIENT_LINKS.map((c) => (
                <CopyButton key={c.id} value={c.build(subUrl)} variant="outline" size="sm" className={cn("w-full", TOUCH)}>
                  {c.label}
                </CopyButton>
              ))}
            </div>
          </div>
        </section>
      </CardContent>
    </Card>
  )
}

function StateNotice({
  info,
  pct,
  days,
  remaining,
  renewHref,
  onStartNextPeriod,
  onContactSupport,
}: {
  info: PortalInfo
  pct: number
  days: number | null
  remaining: number
  renewHref: string
  onStartNextPeriod: () => void
  onContactSupport: () => void
}) {
  const renew = (
    <Button size="sm" className={TOUCH} nativeButton={false} render={<a href={renewHref} />}>
      续费
    </Button>
  )
  const nextReset = info.next_traffic_reset_at ? formatDate(info.next_traffic_reset_at) : null

  if (info.status === "disabled") {
    return (
      <Notice
        tone="destructive"
        title="账户已停用"
        actions={
          <Button size="sm" variant="outline" className={TOUCH} onClick={onContactSupport}>
            联系客服
          </Button>
        }
      >
        所有线路暂时不能用。如有疑问，请提交工单联系客服。
      </Notice>
    )
  }
  if (info.status === "expired") {
    return (
      <Notice tone="destructive" title={`账户已于 ${formatDate(info.expire_at)} 到期`} actions={renew}>
        所有线路已暂停。续费后马上恢复，订阅链接不用换。
      </Notice>
    )
  }
  if (info.status === "limited") {
    const canStart = !nextPeriodBlocker(info)
    return (
      <Notice
        tone="destructive"
        title="本期流量已用完"
        actions={
          <>
            {canStart ? (
              <Button size="sm" className={TOUCH} onClick={onStartNextPeriod}>
                开始下一期
              </Button>
            ) : (
              renew
            )}
          </>
        }
      >
        所有线路已暂停。
        {nextReset ? `${nextReset} 流量会自动重置。` : ""}
        {canStart ? `你还有 ${info.queued_periods} 期没开始，现在开始就能恢复；本期剩下的天数作废。` : "续费后马上开始新的一期。"}
      </Notice>
    )
  }
  if (days != null && days <= 7) {
    return (
      <Notice tone="warning" title={days <= 0 ? "今天到期" : `还有 ${days} 天到期`} actions={renew}>
        到期后线路会暂停。提前续费不会浪费：到期后自动开始新的一期，没用完的流量也会带过去。
      </Notice>
    )
  }
  if (pct >= 90) {
    return (
      <Notice tone="warning" title="流量快用完了" actions={renew}>
        本期已用 {Math.floor(pct)}%，还剩 {formatBytes(remaining)}。{nextReset ? `${nextReset} 会重置。` : info.queued_periods > 0 ? `用完后可以开始下一期。` : ""}
      </Notice>
    )
  }
  return null
}

export function AccountSummarySkeleton() {
  return (
    <Card aria-busy="true" aria-label="正在加载账户信息">
      <CardHeader>
        <Skeleton className="h-6 w-32" />
        <Skeleton className="h-4 w-24" />
      </CardHeader>
      <CardContent className="flex flex-col gap-5">
        <div className="flex flex-col gap-2">
          <Skeleton className="h-4 w-16" />
          <Skeleton className="h-9 w-40" />
          <Skeleton className="h-2 w-full" />
        </div>
        <div className="grid grid-cols-2 gap-3">
          <Skeleton className="h-20" />
          <Skeleton className="h-20" />
        </div>
        <Skeleton className="h-11 w-full" />
      </CardContent>
    </Card>
  )
}
