import * as React from "react"
import { BarChart3Icon, ChevronDownIcon } from "lucide-react"
import { Bar, BarChart, CartesianGrid, Cell, XAxis, YAxis } from "recharts"

import { LoadError } from "@/components/load-error"
import { Button } from "@/components/ui/button"
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { type ChartConfig, ChartContainer, ChartTooltip } from "@/components/ui/chart"
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible"
import { Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { formatBytes } from "@/lib/format"

import type { DailyUsage, NodeUsage } from "./api"
import type { Resource } from "./use-resource"

const chartConfig = { total: { label: "计入流量", color: "var(--chart-1)" } } satisfies ChartConfig

type DaySelection = { day: string | null; onDayChange: (day: string | null) => void }

type Day = { date: string; label: string; total: number; up: number; down: number }

/** 最近 7 天（UTC，与后端一致），没有用量的日子补 0。 */
function lastSevenDays(rows: DailyUsage[]): Day[] {
  const byDate = new Map(rows.map((r) => [r.date, r]))
  const days: Day[] = []
  for (let i = 6; i >= 0; i--) {
    const date = new Date(Date.now() - i * 86_400_000).toISOString().slice(0, 10)
    const r = byDate.get(date)
    const up = r?.upload_bytes ?? 0
    const down = r?.download_bytes ?? 0
    days.push({ date, label: `${Number(date.slice(5, 7))}/${Number(date.slice(8, 10))}`, total: up + down, up, down })
  }
  return days
}

const UNITS: [string, number][] = [
  ["B", 1],
  ["KB", 1024],
  ["MB", 1024 ** 2],
  ["GB", 1024 ** 3],
  ["TB", 1024 ** 4],
]

/** 纵轴刻度：按最大值选单位，步长取 1/2/2.5/5 的整数倍，刻度都是整齐的数。 */
function byteTicks(max: number) {
  let [name, unit] = UNITS[0]!
  for (const u of UNITS) if (max >= u[1]) [name, unit] = u
  if (max <= 0) return { ticks: [0, unit], format: (v: number) => (v === 0 ? "0" : `${v / unit} ${name}`) }
  const rough = max / unit / 4
  const pow = 10 ** Math.floor(Math.log10(rough))
  const step = ([1, 2, 2.5, 5, 10].map((m) => m * pow).find((s) => s >= rough) ?? 10 * pow) * unit
  const ticks: number[] = []
  for (let t = 0; t < max + step; t += step) ticks.push(t)
  return { ticks, format: (v: number) => (v === 0 ? "0" : `${parseFloat((v / unit).toFixed(2))} ${name}`) }
}

function DayTooltip({ active, payload }: { active?: boolean; payload?: ReadonlyArray<{ payload?: Day }> }) {
  const d = payload?.[0]?.payload
  if (!active || !d) return null
  return (
    <div className="grid min-w-36 gap-1 rounded-lg border bg-background px-2.5 py-1.5 text-xs shadow-xl">
      <p className="text-muted-foreground">{d.date}</p>
      <p className="text-sm font-semibold tabular-nums">{formatBytes(d.total)}</p>
      <p className="text-muted-foreground tabular-nums">
        上传 {formatBytes(d.up)} · 下载 {formatBytes(d.down)}
      </p>
    </div>
  )
}

function DailyCard({ daily, day, onDayChange }: { daily: Resource<DailyUsage[]> } & DaySelection) {
  const days = React.useMemo(() => lastSevenDays(daily.data ?? []), [daily.data])
  const max = Math.max(0, ...days.map((d) => d.total))
  const axis = React.useMemo(() => byteTicks(max), [max])
  const sum = days.reduce((s, d) => s + d.total, 0)
  const toggle = (date: string) => onDayChange(date === day ? null : date)

  return (
    <Card>
      <CardHeader>
        <CardTitle>最近 7 天</CardTitle>
        <CardDescription>{daily.data ? `共计入 ${formatBytes(sum)}（按 UTC 日期分天）。点某一天看当天各服务器的用量` : "每天计入的流量"}</CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        {daily.error && !daily.data ? (
          <LoadError message={daily.error.message} onRetry={daily.reload} />
        ) : !daily.data ? (
          <Skeleton className="h-52 w-full" />
        ) : sum === 0 ? (
          <Empty className="border">
            <EmptyHeader>
              <EmptyMedia variant="icon">
                <BarChart3Icon />
              </EmptyMedia>
              <EmptyTitle>最近 7 天没有用量</EmptyTitle>
              <EmptyDescription>重置流量或续费后，之前的每日记录会清空。</EmptyDescription>
            </EmptyHeader>
          </Empty>
        ) : (
          <>
            <ChartContainer config={chartConfig} className="aspect-auto h-52 w-full [&_g]:outline-none">
              <BarChart
                data={days}
                margin={{ top: 8, right: 4, left: 0, bottom: 0 }}
                className="cursor-pointer"
                onClick={(s) => {
                  const d = s.activeTooltipIndex == null ? undefined : days[Number(s.activeTooltipIndex)]
                  if (d) toggle(d.date)
                }}
              >
                <CartesianGrid vertical={false} />
                <XAxis dataKey="label" tickLine={false} axisLine={false} tickMargin={8} interval={0} />
                <YAxis
                  ticks={axis.ticks}
                  domain={[0, axis.ticks[axis.ticks.length - 1] ?? "auto"]}
                  tickFormatter={axis.format}
                  tickLine={false}
                  axisLine={false}
                  width={56}
                />
                <ChartTooltip cursor content={<DayTooltip />} />
                <Bar dataKey="total" fill="var(--color-total)" radius={[4, 4, 0, 0]} maxBarSize={24}>
                  {days.map((d) => (
                    <Cell key={d.date} fillOpacity={day && d.date !== day ? 0.35 : 1} />
                  ))}
                </Bar>
              </BarChart>
            </ChartContainer>
            <Collapsible>
              <CollapsibleTrigger
                render={<Button variant="ghost" size="sm" className="group/trigger -ml-2 self-start text-muted-foreground pointer-coarse:h-10" />}
              >
                <ChevronDownIcon data-icon="inline-start" className="transition-transform group-data-panel-open/trigger:rotate-180" />
                每日明细
              </CollapsibleTrigger>
              <CollapsibleContent>
                <Table className="text-xs">
                  <TableHeader>
                    <TableRow>
                      <TableHead>日期</TableHead>
                      <TableHead className="text-right">上传</TableHead>
                      <TableHead className="text-right">下载</TableHead>
                      <TableHead className="text-right">合计</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {[...days].reverse().map((d) => (
                      <TableRow key={d.date} data-state={d.date === day ? "selected" : undefined} className="cursor-pointer" onClick={() => toggle(d.date)}>
                        <TableCell>
                          {/* 键盘和读屏用这个按钮选日期；点击冒泡到整行处理 */}
                          <button type="button" aria-pressed={d.date === day} className="cursor-pointer underline decoration-dotted underline-offset-4">
                            {d.date.slice(5)}
                          </button>
                        </TableCell>
                        <TableCell className="text-right tabular-nums">{formatBytes(d.up)}</TableCell>
                        <TableCell className="text-right tabular-nums">{formatBytes(d.down)}</TableCell>
                        <TableCell className="text-right font-medium tabular-nums">{formatBytes(d.total)}</TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              </CollapsibleContent>
            </Collapsible>
          </>
        )}
      </CardContent>
    </Card>
  )
}

function NodesCard({ nodes, day, onDayChange }: { nodes: Resource<NodeUsage[]> } & DaySelection) {
  const list = nodes.data ?? []
  const sum = list.reduce((s, n) => s + n.total_bytes, 0)
  return (
    <Card>
      <CardHeader>
        <CardTitle>按服务器</CardTitle>
        <CardDescription>
          {day ? `${day}（UTC）` : "本期（上次重置以来）"}每台服务器的流量。实际流量是服务器网卡实测的上传加下载；计费流量是实际流量乘线路倍率，计入你的额度。
        </CardDescription>
        {day ? (
          <CardAction>
            <Button variant="outline" size="sm" className="pointer-coarse:h-10" onClick={() => onDayChange(null)}>
              看整个周期
            </Button>
          </CardAction>
        ) : null}
      </CardHeader>
      <CardContent>
        {nodes.error && !nodes.data ? (
          <LoadError message={nodes.error.message} onRetry={nodes.reload} />
        ) : !nodes.data ? (
          <div className="flex flex-col gap-4">
            {Array.from({ length: 3 }, (_, i) => (
              <Skeleton key={i} className="h-10 w-full" />
            ))}
          </div>
        ) : list.length === 0 ? (
          <p className="py-4 text-center text-sm text-muted-foreground">{day ? "这天没有用量" : "本期还没有用量"}</p>
        ) : (
          <ul className="flex flex-col gap-4">
            {list.map((n) => {
              const share = sum > 0 ? (n.total_bytes / sum) * 100 : 0
              return (
                <li key={n.node_id || n.node_name} className="flex flex-col gap-1.5">
                  <div className="flex items-baseline justify-between gap-3 text-sm">
                    <span className="min-w-0 truncate font-medium">{n.node_name}</span>
                    <span className="shrink-0 tabular-nums">计费 {formatBytes(n.total_bytes)}</span>
                  </div>
                  <div className="h-1.5 w-full overflow-hidden rounded-full bg-muted" aria-hidden>
                    <div className="h-full rounded-full bg-chart-1" style={{ width: `${Math.max(share, 0.5)}%` }} />
                  </div>
                  <p className="flex justify-between gap-3 text-xs text-muted-foreground">
                    <span>占 {share < 1 ? "不到 1" : Math.round(share)}%</span>
                    <span className="tabular-nums">实际 {formatBytes(n.measured_bytes)}</span>
                  </p>
                </li>
              )
            })}
          </ul>
        )}
      </CardContent>
    </Card>
  )
}

export function UsagePanel({ daily, nodes, day, onDayChange }: { daily: Resource<DailyUsage[]>; nodes: Resource<NodeUsage[]> } & DaySelection) {
  return (
    <div className="flex flex-col gap-4">
      <DailyCard daily={daily} day={day} onDayChange={onDayChange} />
      <NodesCard nodes={nodes} day={day} onDayChange={onDayChange} />
    </div>
  )
}
