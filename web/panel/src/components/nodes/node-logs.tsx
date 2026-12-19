import * as React from "react"
import { ArrowDownToLineIcon, EraserIcon, PauseIcon, RotateCwIcon, SearchIcon, UnplugIcon } from "lucide-react"

import { CopyButton } from "@/components/copy-button"
import { useEventStream } from "@/components/nodes/node-api"
import { StatusBadge } from "@/components/status-badge"
import { Button } from "@/components/ui/button"
import { Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty"
import { InputGroup, InputGroupAddon, InputGroupInput } from "@/components/ui/input-group"
import { cn } from "@/lib/utils"
import type { Node } from "@/lib/types"

/** 最多留这么多行，旧的丢掉。 */
const MAX_LINES = 3000

type LogLine = { id: number; text: string }

function lineClass(text: string) {
  if (/\bERROR\b|（节点:|（与节点的连接断开了）/.test(text)) return "text-destructive"
  if (/\bWARN\b/.test(text)) return "text-warning"
  return undefined
}

/** 实时日志：先收到最近 300 行，然后持续追加。滚上去看旧日志时自动暂停跟随。 */
export function NodeLogs({ node }: { node: Node }) {
  const [lines, setLines] = React.useState<LogLine[]>([])
  const [follow, setFollow] = React.useState(true)
  const [filter, setFilter] = React.useState("")
  const seq = React.useRef(0)
  const box = React.useRef<HTMLDivElement>(null)

  const { state, error, reconnect } = useEventStream(node.online ? `/v1/nodes/${node.id}/runtime/logs/stream` : null, (data) => {
    const add = data.split("\n").map((text) => ({ id: seq.current++, text }))
    setLines((prev) => {
      const next = prev.concat(add)
      return next.length > MAX_LINES ? next.slice(-MAX_LINES) : next
    })
  })

  const q = filter.trim().toLowerCase()
  const shown = q ? lines.filter((l) => l.text.toLowerCase().includes(q)) : lines

  React.useLayoutEffect(() => {
    const el = box.current
    if (follow && el) el.scrollTop = el.scrollHeight
  }, [shown.length, follow])

  function onScroll() {
    const el = box.current
    if (!el) return
    const atBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 24
    if (atBottom !== follow) setFollow(atBottom)
  }

  function restart() {
    // 重连后服务端会再发一遍最近 300 行，先清掉免得重复
    setLines([])
    setFollow(true)
    reconnect()
  }

  if (!node.online) {
    return (
      <Empty className="border">
        <EmptyHeader>
          <EmptyMedia variant="icon">
            <UnplugIcon />
          </EmptyMedia>
          <EmptyTitle>节点离线，看不到日志</EmptyTitle>
          <EmptyDescription>日志是通过节点和面板的长连接实时读取的；节点连上面板后这里会自动开始显示。</EmptyDescription>
        </EmptyHeader>
      </Empty>
    )
  }

  const badge =
    state === "open" ? (
      <StatusBadge tone="success">实时</StatusBadge>
    ) : state === "connecting" ? (
      <StatusBadge tone="muted">连接中…</StatusBadge>
    ) : state === "error" ? (
      <StatusBadge tone="destructive" title={error ?? undefined}>
        出错：{error}
      </StatusBadge>
    ) : (
      <StatusBadge tone="muted">已断开</StatusBadge>
    )

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2">
        {badge}
        {state === "error" || state === "closed" ? (
          <Button variant="outline" size="sm" onClick={restart}>
            <RotateCwIcon data-icon="inline-start" />
            重新连接
          </Button>
        ) : null}
        <div className="ml-auto flex flex-wrap items-center gap-2">
          <InputGroup className="w-full sm:w-56">
            <InputGroupInput type="search" placeholder="筛选日志" aria-label="筛选日志" value={filter} onChange={(e) => setFilter(e.target.value)} />
            <InputGroupAddon>
              <SearchIcon />
            </InputGroupAddon>
          </InputGroup>
          <Button variant="outline" size="sm" aria-pressed={!follow} onClick={() => setFollow((f) => !f)}>
            {follow ? <PauseIcon data-icon="inline-start" /> : <ArrowDownToLineIcon data-icon="inline-start" />}
            {follow ? "暂停滚动" : "跟随最新"}
          </Button>
          <Button variant="outline" size="sm" onClick={() => setLines([])} disabled={!lines.length}>
            <EraserIcon data-icon="inline-start" />
            清屏
          </Button>
          <CopyButton value={shown.map((l) => l.text).join("\n")} label="复制显示的日志" variant="outline" />
        </div>
      </div>

      <div
        ref={box}
        onScroll={onScroll}
        role="log"
        aria-label={`${node.name} 的日志`}
        tabIndex={0}
        className="h-[60vh] min-h-64 overflow-auto rounded-lg border bg-muted/40 p-3 font-mono text-xs leading-relaxed focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:outline-none"
      >
        {shown.length ? (
          shown.map((l) => (
            <div key={l.id} className={cn("break-all whitespace-pre-wrap", lineClass(l.text))}>
              {l.text}
            </div>
          ))
        ) : (
          <p className="text-muted-foreground">{q ? "没有匹配的日志" : state === "open" ? "还没有日志" : "等待日志…"}</p>
        )}
      </div>
      <p className="text-xs text-muted-foreground tabular-nums">
        {q ? `${shown.length} / ${lines.length} 行` : `${lines.length} 行`}，最多保留最近 {MAX_LINES} 行
      </p>
    </div>
  )
}
