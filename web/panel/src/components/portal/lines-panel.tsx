import * as React from "react"
import { RouteIcon } from "lucide-react"
import { toast } from "sonner"

import { LoadError } from "@/components/load-error"
import { Button } from "@/components/ui/button"
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty"
import { Field, FieldContent, FieldDescription, FieldLabel } from "@/components/ui/field"
import { Skeleton } from "@/components/ui/skeleton"
import { Switch } from "@/components/ui/switch"
import { hostSubName } from "@/lib/format"

import type { PortalApi, PortalHost } from "./api"
import { Notice } from "./public-shell"
import { errorText } from "./request"
import type { Resource } from "./use-resource"

const regionNames = (() => {
  try {
    return new Intl.DisplayNames(["zh-CN"], { type: "region" })
  } catch {
    return null
  }
})()

function regionName(code: string) {
  if (!code) return "其他"
  try {
    return regionNames?.of(code.toUpperCase()) ?? code
  } catch {
    return code
  }
}

/** 倍数不是 1 时说明怎么计流量，如“按 0.5 倍计流量”。 */
function rateText(rate: number | undefined) {
  if (rate == null || !Number.isFinite(rate) || rate <= 0 || Math.abs(rate - 1) < 0.005) return null
  return `按 ${parseFloat(rate.toFixed(2))} 倍计流量`
}

function protocolName(p: string) {
  if (p === "shadowsocks") return "Shadowsocks"
  if (p === "anytls") return "AnyTLS"
  if (p === "nyx") return "Nyx"
  if (p === "tsubasa") return "Tsubasa"
  return p.toUpperCase()
}

/** 按国家/地区分组，保持后端给的顺序。 */
function groupByRegion(hosts: PortalHost[]) {
  const groups = new Map<string, PortalHost[]>()
  for (const h of hosts) groups.set(h.country, [...(groups.get(h.country) ?? []), h])
  return [...groups.entries()].map(([code, list]) => ({ code, name: regionName(code), list }))
}

export function LinesPanel({ hosts, api }: { hosts: Resource<PortalHost[]>; api: PortalApi }) {
  const [busy, setBusy] = React.useState<Set<string>>(() => new Set())
  const list = hosts.data ?? []
  const shown = list.filter((h) => !h.excluded).length

  function patch(ids: Set<string>, excluded: boolean) {
    hosts.setData((d) => d?.map((h) => (ids.has(h.host_id) ? { ...h, excluded } : h)) ?? d)
  }
  function markBusy(ids: string[], on: boolean) {
    setBusy((prev) => {
      const next = new Set(prev)
      for (const id of ids) on ? next.add(id) : next.delete(id)
      return next
    })
  }

  /** 先改界面，失败再改回来。 */
  async function setShown(targets: PortalHost[], show: boolean) {
    const changing = targets.filter((h) => h.excluded === show && !busy.has(h.host_id))
    if (!changing.length) return
    const ids = changing.map((h) => h.host_id)
    patch(new Set(ids), !show)
    markBusy(ids, true)
    const results = await Promise.allSettled(ids.map((id) => api.setExcluded(id, !show)))
    markBusy(ids, false)
    const failed = new Set(ids.filter((_, i) => results[i]?.status === "rejected"))
    if (failed.size) {
      patch(failed, show)
      const first = results.find((r) => r.status === "rejected") as PromiseRejectedResult | undefined
      toast.error(failed.size === ids.length ? errorText(first?.reason, "保存失败，请重试") : `有 ${failed.size} 条线路没改成功，请重试`)
    } else if (ids.length > 1) {
      toast.success(show ? `已开启 ${ids.length} 条线路` : `已关闭 ${ids.length} 条线路`)
    }
  }

  return (
    <Card>
      <CardHeader>
        <CardTitle>线路</CardTitle>
        <CardDescription>关掉的线路不会出现在订阅里。改完后在客户端里“更新订阅”就能看到变化。没有标倍数的线路按实际流量计。</CardDescription>
        {hosts.data && list.length ? (
          <CardAction className="text-sm whitespace-nowrap text-muted-foreground tabular-nums">
            开启 {shown}/{list.length}
          </CardAction>
        ) : null}
      </CardHeader>
      <CardContent className="flex flex-col gap-5">
        {hosts.error && !hosts.data ? (
          <LoadError message={hosts.error.message} onRetry={hosts.reload} />
        ) : !hosts.data ? (
          <div className="flex flex-col gap-2">
            {Array.from({ length: 5 }, (_, i) => (
              <Skeleton key={i} className="h-12 w-full" />
            ))}
          </div>
        ) : list.length === 0 ? (
          <Empty className="border">
            <EmptyHeader>
              <EmptyMedia variant="icon">
                <RouteIcon />
              </EmptyMedia>
              <EmptyTitle>暂时没有可用线路</EmptyTitle>
              <EmptyDescription>账户还没有分配线路，或线路正在维护。有疑问请提交工单。</EmptyDescription>
            </EmptyHeader>
          </Empty>
        ) : (
          <>
            {shown === 0 ? (
              <Notice tone="warning" title="所有线路都关掉了">
                订阅里不会有任何线路，客户端将无法连接。至少开启一条。
              </Notice>
            ) : null}
            {groupByRegion(list).map((g) => {
              const allOn = g.list.every((h) => !h.excluded)
              return (
                <section key={g.code || "other"} aria-labelledby={`region-${g.code || "other"}`} className="flex flex-col gap-2">
                  <div className="flex items-center justify-between gap-2">
                    <h3 id={`region-${g.code || "other"}`} className="text-sm font-medium">
                      {g.name}
                      <span className="ml-1.5 font-normal text-muted-foreground">{g.list.length} 条</span>
                    </h3>
                    {g.list.length > 1 ? (
                      <Button
                        variant="ghost"
                        size="sm"
                        className="pointer-coarse:h-9"
                        aria-label={allOn ? `关闭${g.name}的全部线路` : `开启${g.name}的全部线路`}
                        onClick={() => setShown(g.list, !allOn)}
                      >
                        {allOn ? "全部关闭" : "全部开启"}
                      </Button>
                    ) : null}
                  </div>
                  <ul className="divide-y rounded-lg border">
                    {g.list.map((h) => {
                      const id = `line-${h.host_id}`
                      const name = hostSubName(h) || h.node_name || "未命名线路"
                      return (
                        <li key={h.host_id}>
                          <Field orientation="horizontal" className="min-h-14 items-center px-3 py-2.5 has-[>[data-slot=field-content]]:items-center">
                            <FieldContent className="min-w-0">
                              <FieldLabel htmlFor={id} className="w-full break-words">
                                {name}
                              </FieldLabel>
                              <FieldDescription className="text-xs">
                                {[protocolName(h.protocol), rateText(h.traffic_rate), h.excluded ? "不在订阅里" : null].filter(Boolean).join(" · ")}
                              </FieldDescription>
                            </FieldContent>
                            <Switch
                              id={id}
                              checked={!h.excluded}
                              disabled={busy.has(h.host_id)}
                              onCheckedChange={(on) => setShown([h], on)}
                            />
                          </Field>
                        </li>
                      )
                    })}
                  </ul>
                </section>
              )
            })}
          </>
        )}
      </CardContent>
    </Card>
  )
}
