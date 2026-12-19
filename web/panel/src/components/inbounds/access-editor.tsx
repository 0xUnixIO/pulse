import * as React from "react"
import { Link } from "@tanstack/react-router"
import { RotateCwIcon, SearchIcon } from "lucide-react"

import { StatusBadge, type Tone } from "@/components/status-badge"
import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import { Field, FieldDescription, FieldLabel, FieldLegend, FieldSet } from "@/components/ui/field"
import { InputGroup, InputGroupAddon, InputGroupInput } from "@/components/ui/input-group"
import { Skeleton } from "@/components/ui/skeleton"
import type { User, UserGroup, UserStatus } from "@/lib/types"
import { cn } from "@/lib/utils"

const STATUS: Partial<Record<UserStatus, { text: string; tone: Tone }>> = {
  disabled: { text: "已停用", tone: "muted" },
  limited: { text: "流量用完", tone: "warning" },
  expired: { text: "已过期", tone: "destructive" },
}

/** 哪些用户能用这条线路：勾选用户组（组员自动获得），再单独勾选用户。 */
export function AccessEditor({
  groups,
  groupIds,
  onGroupIds,
  viaGroup,
  users,
  usersError,
  onRetry,
  direct,
  onDirect,
}: {
  groups: UserGroup[]
  groupIds: string[]
  onGroupIds: (ids: string[]) => void
  /** 通过用户组能用这条线路的用户 → 组名（不知道是哪个组时为空数组）。 */
  viaGroup: Map<string, string[]>
  users: User[] | null
  usersError: string | null
  onRetry: () => void
  /** 单独授权的用户；null 表示还没加载出来（保存时不动单独授权）。 */
  direct: string[] | null
  onDirect: (ids: string[]) => void
}) {
  const [q, setQ] = React.useState("")

  const selected = new Set(direct ?? [])
  const needle = q.trim().toLowerCase()
  const shown = (users ?? []).filter((u) => !needle || u.username.toLowerCase().includes(needle) || u.note?.toLowerCase().includes(needle))
  const directCount = (users ?? []).filter((u) => selected.has(u.id) && !viaGroup.has(u.id)).length
  const total = viaGroup.size + directCount

  // 只动单独授权；来自用户组的用户在这里锁定，他们身上原有的单独授权保持不变
  function toggle(ids: string[], on: boolean) {
    const next = new Set(direct ?? [])
    for (const id of ids.filter((x) => !viaGroup.has(x))) {
      if (on) next.add(id)
      else next.delete(id)
    }
    onDirect([...next])
  }

  return (
    <div className="flex flex-col gap-5">
      <FieldSet>
        <FieldLegend variant="label">用户组</FieldLegend>
        <FieldDescription>勾选的组里的成员都能用这条线路，以后加入组的人也会有。组员在用户组页管理。</FieldDescription>
        {groups.length === 0 ? (
          <p className="text-sm text-muted-foreground">
            还没有用户组，可以到
            <Link to="/panel/user-groups" className="mx-1 text-foreground underline underline-offset-4">
              用户组
            </Link>
            页创建。
          </p>
        ) : (
          <div className="flex flex-col divide-y rounded-lg border">
            {groups.map((g) => (
              <Field key={g.id} orientation="horizontal" className="px-3 py-2">
                <Checkbox
                  id={`access-group-${g.id}`}
                  checked={groupIds.includes(g.id)}
                  onCheckedChange={(c) => onGroupIds(c ? [...groupIds, g.id] : groupIds.filter((x) => x !== g.id))}
                />
                <FieldLabel htmlFor={`access-group-${g.id}`} className="min-w-0 flex-1 font-normal">
                  <span className="truncate">{g.name}</span>
                  {g.remark ? <span className="truncate text-muted-foreground">{g.remark}</span> : null}
                </FieldLabel>
                <span className="shrink-0 text-xs text-muted-foreground tabular-nums">{g.member_count ?? 0} 人</span>
              </Field>
            ))}
          </div>
        )}
      </FieldSet>

      <FieldSet>
        <FieldLegend variant="label">单独授权</FieldLegend>
        <FieldDescription>给用户单独开这条线路。通过用户组获得的用户在这里锁定，要在用户组里管理。</FieldDescription>
        {usersError ? (
          <div role="alert" className="flex flex-col items-start gap-2 rounded-lg border p-3 text-sm">
            <p>用户列表没加载出来：{usersError}</p>
            <p className="text-muted-foreground">现在保存不会改动单独授权。</p>
            <Button type="button" variant="outline" size="sm" onClick={onRetry}>
              <RotateCwIcon data-icon="inline-start" />
              重试
            </Button>
          </div>
        ) : users === null || direct === null ? (
          <div className="flex flex-col gap-2">
            {Array.from({ length: 4 }, (_, i) => (
              <Skeleton key={i} className="h-8 w-full" />
            ))}
          </div>
        ) : users.length === 0 ? (
          <p className="text-sm text-muted-foreground">还没有用户。</p>
        ) : (
          <div className="flex flex-col gap-2">
            <div className="flex flex-wrap items-center gap-2">
              <InputGroup className="min-w-40 flex-1">
                <InputGroupAddon>
                  <SearchIcon />
                </InputGroupAddon>
                <InputGroupInput
                  value={q}
                  onChange={(e) => setQ(e.target.value)}
                  placeholder="搜索用户名或备注"
                  aria-label="搜索用户"
                  autoComplete="off"
                  spellCheck={false}
                />
              </InputGroup>
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={() => toggle(shown.filter((u) => !viaGroup.has(u.id)).map((u) => u.id), true)}
              >
                {needle ? "勾选搜到的" : "全选"}
              </Button>
              <Button type="button" variant="ghost" size="sm" disabled={!directCount} onClick={() => toggle(shown.map((u) => u.id), false)}>
                {needle ? "取消搜到的" : "清空"}
              </Button>
            </div>
            <ul className="max-h-72 overflow-y-auto rounded-lg border" aria-label="用户">
              {shown.length === 0 ? (
                <li className="p-4 text-center text-sm text-muted-foreground">没有匹配的用户</li>
              ) : (
                shown.map((u) => {
                  const via = viaGroup.get(u.id)
                  const status = STATUS[(u.effective_status ?? u.status) as UserStatus]
                  return (
                    <li key={u.id}>
                      <label
                        className={cn(
                          "flex items-center gap-2 border-b px-3 py-2 text-sm last:border-b-0 hover:bg-muted/40",
                          via ? "cursor-default" : "cursor-pointer"
                        )}
                      >
                        <Checkbox checked={!!via || selected.has(u.id)} disabled={!!via} onCheckedChange={(c) => toggle([u.id], !!c)} />
                        <span className="min-w-0 truncate">{u.username}</span>
                        {u.note ? <span className="hidden min-w-0 truncate text-xs text-muted-foreground sm:inline">{u.note}</span> : null}
                        <span className="ml-auto flex shrink-0 items-center gap-2">
                          {via ? (
                            <span className="text-xs text-muted-foreground" title="来自用户组，在用户组里管理">
                              {via.length ? `来自「${via.join("」「")}」` : "来自用户组"}
                            </span>
                          ) : null}
                          {status ? (
                            <StatusBadge tone={status.tone} className="text-xs">
                              {status.text}
                            </StatusBadge>
                          ) : null}
                        </span>
                      </label>
                    </li>
                  )
                })
              )}
            </ul>
          </div>
        )}
      </FieldSet>

      <p className="text-sm text-muted-foreground" aria-live="polite">
        共 <span className="text-foreground tabular-nums">{total}</span> 人能用这条线路
        {users && direct ? `：用户组 ${viaGroup.size} 人，单独 ${directCount} 人` : null}
      </p>
    </div>
  )
}
