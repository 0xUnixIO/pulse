import * as React from "react"
import { RotateCwIcon, SendIcon } from "lucide-react"
import { toast } from "sonner"

import { LoadError } from "@/components/load-error"
import { Button } from "@/components/ui/button"
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import { formatBytes } from "@/lib/format"
import { cn } from "@/lib/utils"

import { errorMessage, useLoad } from "./use-load"

type DbStats = { size_bytes: number; ping_latency_ms: number; tables: Record<string, number> }

const nf = new Intl.NumberFormat("zh-CN")

export function DatabaseCard() {
  const stats = useLoad<DbStats>("/system/db/stats")
  const [refreshing, setRefreshing] = React.useState(false)
  const [showEmpty, setShowEmpty] = React.useState(false)
  const data = stats.data

  async function refresh() {
    setRefreshing(true)
    await stats.reload()
    setRefreshing(false)
  }

  const rows = data ? Object.entries(data.tables).sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0])) : []
  const empty = rows.filter(([, n]) => n === 0).length
  const total = rows.reduce((s, [, n]) => s + n, 0)
  const visible = showEmpty ? rows : rows.filter(([, n]) => n > 0)

  return (
    <Card>
      <CardHeader>
        <CardTitle>数据库</CardTitle>
        <CardDescription>PostgreSQL 的大小、延迟和每张表的行数。</CardDescription>
        <CardAction>
          <Button variant="ghost" size="icon-sm" aria-label="刷新数据库统计" disabled={refreshing} onClick={refresh}>
            {refreshing ? <Spinner /> : <RotateCwIcon />}
          </Button>
        </CardAction>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        {stats.error && !data ? (
          <LoadError message={stats.error} onRetry={stats.reload} />
        ) : !data ? (
          <>
            <Skeleton className="h-14 w-full" />
            <Skeleton className="h-40 w-full" />
          </>
        ) : (
          <>
            <dl className="grid grid-cols-2 gap-x-6 gap-y-3 sm:grid-cols-4">
              <Stat label="大小" value={formatBytes(data.size_bytes)} />
              <Stat label="延迟" value={`${data.ping_latency_ms.toFixed(1)} ms`} />
              <Stat label="表" value={nf.format(rows.length)} />
              <Stat label="总行数" value={nf.format(total)} />
            </dl>
            <div className="overflow-hidden rounded-lg border">
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>表</TableHead>
                    <TableHead className="text-right">行数</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {visible.map(([name, n]) => (
                    <TableRow key={name}>
                      <TableCell className="font-mono text-xs">{name}</TableCell>
                      <TableCell className={cn("text-right tabular-nums", n === 0 && "text-muted-foreground")}>{nf.format(n)}</TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </div>
            {empty > 0 ? (
              <Button variant="link" size="sm" className="self-start px-0" onClick={() => setShowEmpty((v) => !v)}>
                {showEmpty ? "隐藏空表" : `显示 ${empty} 张空表`}
              </Button>
            ) : null}
          </>
        )}
      </CardContent>
    </Card>
  )
}

function Stat({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex flex-col gap-0.5">
      <dt className="text-sm text-muted-foreground">{label}</dt>
      <dd className="text-lg font-medium tabular-nums">{value}</dd>
    </div>
  )
}

export function NodeApplyCard() {
  const onAuthError = useAuthErrorHandler()
  const [busy, setBusy] = React.useState(false)

  async function apply() {
    setBusy(true)
    try {
      const r = await api.post<{ nodes: number }>("/system/nodes/apply", {})
      toast.success(r.nodes ? `已通知 ${r.nodes} 个在线节点重新下发` : "没有在线的节点")
    } catch (e) {
      if (!onAuthError(e)) toast.error(errorMessage(e, "下发失败"))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Card>
      <CardHeader>
        <CardTitle>节点配置</CardTitle>
        <CardDescription>改了用户、线路、节点后会自动下发。节点上的配置看起来不对时，可以让所有在线节点强制重新拉一次。</CardDescription>
        <CardAction>
          <Button variant="outline" size="sm" disabled={busy} onClick={apply}>
            {busy ? <Spinner data-icon="inline-start" /> : <SendIcon data-icon="inline-start" />}
            全部重新下发
          </Button>
        </CardAction>
      </CardHeader>
    </Card>
  )
}
