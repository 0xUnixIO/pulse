import * as React from "react"
import { ArrowRightIcon, SearchIcon } from "lucide-react"

import { Badge } from "@/components/ui/badge"
import { Checkbox } from "@/components/ui/checkbox"
import { InputGroup, InputGroupAddon, InputGroupInput } from "@/components/ui/input-group"
import { type Line, protocolLabel } from "@/lib/lines"
import { cn } from "@/lib/utils"

/**
 * 线路多选：按节点分组，可搜索，每组一个"全选"。
 * 停用节点上的线路排在最后并标出来。
 */
export function LinePicker({
  lines,
  value,
  onChange,
  /** 这些线路来自用户组：显示为已选、不能在这里取消。 */
  locked = [],
  lockedHint = "来自用户组",
  className,
  id,
}: {
  lines: Line[]
  value: string[]
  onChange: (ids: string[]) => void
  locked?: string[]
  lockedHint?: string
  className?: string
  id?: string
}) {
  const [q, setQ] = React.useState("")
  const selected = new Set(value)
  const fixed = new Set(locked)

  const groups = React.useMemo(() => {
    const needle = q.trim().toLowerCase()
    const match = (l: Line) =>
      !needle ||
      [l.label, l.node?.name, l.relay?.name, l.inbound.tag, protocolLabel(l.inbound)].some((s) => s?.toLowerCase().includes(needle))
    const m = new Map<string, { name: string; disabled: boolean; lines: Line[] }>()
    for (const l of lines.filter(match)) {
      const key = l.inbound.node_id
      const g = m.get(key) ?? { name: l.node?.name ?? "未知节点", disabled: !!l.node?.disabled, lines: [] }
      g.lines.push(l)
      m.set(key, g)
    }
    return [...m.entries()].sort(([, a], [, b]) => Number(a.disabled) - Number(b.disabled) || a.name.localeCompare(b.name, "zh"))
  }, [lines, q])

  function toggle(ids: string[], on: boolean) {
    const next = new Set(value)
    for (const i of ids) {
      if (fixed.has(i)) continue
      if (on) next.add(i)
      else next.delete(i)
    }
    onChange([...next])
  }

  const total = lines.length
  const count = lines.filter((l) => selected.has(l.id) || fixed.has(l.id)).length

  return (
    <div className={cn("flex flex-col gap-2", className)}>
      <div className="flex items-center gap-2">
        <InputGroup className="flex-1">
          <InputGroupAddon>
            <SearchIcon />
          </InputGroupAddon>
          <InputGroupInput
            id={id}
            value={q}
            onChange={(e) => setQ(e.target.value)}
            placeholder="搜索线路或节点"
            aria-label="搜索线路"
            autoComplete="off"
            spellCheck={false}
          />
        </InputGroup>
        <span className="shrink-0 text-sm text-muted-foreground tabular-nums" aria-live="polite">
          已选 {count}/{total}
        </span>
      </div>
      <div className="max-h-80 overflow-y-auto rounded-lg border">
        {groups.length === 0 ? (
          <p className="p-4 text-center text-sm text-muted-foreground">没有匹配的线路</p>
        ) : (
          groups.map(([nodeId, g]) => {
            const ids = g.lines.map((l) => l.id)
            const on = ids.filter((i) => selected.has(i) || fixed.has(i)).length
            const groupId = `lp-${nodeId}`
            return (
              <div key={nodeId} role="group" aria-labelledby={groupId} className="border-b last:border-b-0">
                <label className="sticky top-0 z-[1] flex cursor-pointer items-center gap-2 bg-muted/60 px-3 py-2 text-sm font-medium backdrop-blur">
                  <Checkbox
                    checked={on === ids.length && ids.length > 0}
                    indeterminate={on > 0 && on < ids.length}
                    onCheckedChange={(c) => toggle(ids, !!c)}
                    aria-label={`全选 ${g.name}`}
                  />
                  <span id={groupId}>{g.name}</span>
                  {g.disabled ? <Badge variant="outline">已停用</Badge> : null}
                  <span className="ml-auto text-xs font-normal text-muted-foreground tabular-nums">
                    {on}/{ids.length}
                  </span>
                </label>
                <ul>
                  {g.lines.map((l) => {
                    const isFixed = fixed.has(l.id)
                    return (
                      <li key={l.id}>
                        <label
                          className={cn(
                            "flex items-center gap-2 px-3 py-2 pl-9 text-sm hover:bg-muted/40",
                            isFixed ? "cursor-default" : "cursor-pointer"
                          )}
                        >
                          <Checkbox
                            checked={selected.has(l.id) || isFixed}
                            disabled={isFixed}
                            onCheckedChange={(c) => toggle([l.id], !!c)}
                          />
                          <span className="min-w-0 truncate">{l.label}</span>
                          {l.relay ? (
                            <span className="inline-flex shrink-0 items-center gap-1 text-xs text-muted-foreground">
                              <ArrowRightIcon className="size-3" aria-label="中转到" />
                              {l.relay.name}
                            </span>
                          ) : null}
                          <span className="ml-auto flex shrink-0 items-center gap-1.5">
                            {isFixed ? <span className="text-xs text-muted-foreground">{lockedHint}</span> : null}
                            {l.inbound.traffic_rate !== 1 ? (
                              <Badge variant="secondary" className="tabular-nums">
                                ×{l.inbound.traffic_rate}
                              </Badge>
                            ) : null}
                            <span className="font-mono text-xs text-muted-foreground">{protocolLabel(l.inbound)}</span>
                          </span>
                        </label>
                      </li>
                    )
                  })}
                </ul>
              </div>
            )
          })
        )}
      </div>
    </div>
  )
}
