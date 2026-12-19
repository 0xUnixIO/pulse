import * as React from "react"
import { toast } from "sonner"

import { LinePicker } from "@/components/line-picker"
import { LoadError } from "@/components/load-error"
import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import { Field, FieldContent, FieldDescription, FieldLabel, FieldLegend, FieldSet } from "@/components/ui/field"
import { SheetFooter } from "@/components/ui/sheet"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import type { Line } from "@/lib/lines"
import type { UserGroup } from "@/lib/types"

import { errorText, type PanelUser, splitIds, type UserGrant } from "./shared"

/** 选中的用户组带来的线路（在线路选择里锁定）。 */
export function groupLines(groups: UserGroup[], groupIds: string[]) {
  const ids = new Set<string>()
  for (const g of groups) if (groupIds.includes(g.id)) for (const i of splitIds(g.inbound_ids)) ids.add(i)
  return [...ids]
}

/** 用户组勾选 + 线路选择。新建表单和「线路」标签页共用。 */
export function LineFields({
  idPrefix,
  groups,
  lines,
  groupIds,
  onGroupIds,
  direct,
  onDirect,
}: {
  idPrefix: string
  groups: UserGroup[]
  lines: Line[]
  groupIds: string[]
  onGroupIds: (ids: string[]) => void
  direct: string[]
  onDirect: (ids: string[]) => void
}) {
  const locked = groupLines(groups, groupIds)
  return (
    <>
      <FieldSet>
        <FieldLegend variant="label">用户组</FieldLegend>
        <FieldDescription>成员自动获得组里的全部线路，组的线路有变动时同步。</FieldDescription>
        {groups.length === 0 ? (
          <p className="text-sm text-muted-foreground">还没有用户组，可以只单独授权线路。</p>
        ) : (
          <div className="flex flex-col gap-3">
            {groups.map((g) => {
              const id = `${idPrefix}-group-${g.id}`
              return (
                <Field key={g.id} orientation="horizontal">
                  <Checkbox
                    id={id}
                    checked={groupIds.includes(g.id)}
                    onCheckedChange={(on) => onGroupIds(on ? [...groupIds, g.id] : groupIds.filter((x) => x !== g.id))}
                  />
                  <FieldContent>
                    <FieldLabel htmlFor={id}>{g.name}</FieldLabel>
                    <FieldDescription>
                      {splitIds(g.inbound_ids).length} 条线路{g.remark ? ` · ${g.remark}` : ""}
                    </FieldDescription>
                  </FieldContent>
                </Field>
              )
            })}
          </div>
        )}
      </FieldSet>
      <Field>
        <FieldLabel htmlFor={`${idPrefix}-lines`}>线路</FieldLabel>
        <FieldDescription>来自用户组的线路已勾选，要去掉请取消对应的用户组；其余勾选的是单独授权。</FieldDescription>
        <LinePicker id={`${idPrefix}-lines`} lines={lines} value={direct} onChange={onDirect} locked={locked} />
      </Field>
    </>
  )
}

/** 「线路」标签页：读出现有授权，改用户组和单独授权后一起保存。 */
export function UserLines({
  user,
  groups,
  groupsError,
  lines,
  linesLoading,
  linesError,
  onRetry,
  onSaved,
}: {
  user: PanelUser
  groups: UserGroup[] | null
  groupsError: string | null
  lines: Line[]
  linesLoading: boolean
  linesError: string | null
  onRetry: () => void
  onSaved: () => Promise<void>
}) {
  const onAuthError = useAuthErrorHandler()
  const [grants, setGrants] = React.useState<UserGrant[] | null>(null)
  const [grantsError, setGrantsError] = React.useState<string | null>(null)
  const [groupIds, setGroupIds] = React.useState<string[] | null>(null)
  const [direct, setDirect] = React.useState<string[]>([])
  const [saving, setSaving] = React.useState(false)

  const loadGrants = React.useCallback(async () => {
    try {
      const r = await api.get<{ inbounds: UserGrant[] }>(`/users/${user.id}/inbounds`)
      setGrants(r.inbounds)
      setDirect([...new Set(r.inbounds.filter((g) => !g.group_id).map((g) => g.inbound_id))])
      setGrantsError(null)
    } catch (e) {
      if (!onAuthError(e)) setGrantsError(errorText(e, "加载线路失败"))
    }
  }, [user.id, onAuthError])

  React.useEffect(() => {
    loadGrants()
  }, [loadGrants])

  // 用户组列表到了以后，按成员关系初始化勾选
  const memberOf = React.useMemo(() => groups?.filter((g) => g.member_ids?.includes(user.id)).map((g) => g.id) ?? null, [groups, user.id])
  React.useEffect(() => {
    if (memberOf && groupIds === null) setGroupIds(memberOf)
  }, [memberOf, groupIds])

  const error = grantsError ?? groupsError ?? linesError
  if (error) {
    return (
      <div className="p-4">
        <LoadError
          message={error}
          onRetry={() => {
            if (grantsError) loadGrants()
            onRetry()
          }}
        />
      </div>
    )
  }
  if (!grants || !groups || !groupIds || linesLoading) {
    return (
      <div className="flex flex-col gap-3 p-4">
        <Skeleton className="h-5 w-24" />
        <Skeleton className="h-9 w-full" />
        <Skeleton className="h-60 w-full" />
      </div>
    )
  }

  async function save(e: React.FormEvent) {
    e.preventDefault()
    if (!groups || !groupIds) return
    setSaving(true)
    try {
      // 组线路由 group_ids 管；inbound_ids 只放单独授权：不属于所选组的勾选，
      // 加上原来就单独授权过的组线路（锁定显示、不能在这里取消，不能因为也在组里就删掉）
      const locked = new Set(groupLines(groups, groupIds))
      const hadDirect = new Set(grants?.filter((g) => !g.group_id).map((g) => g.inbound_id))
      const inbound_ids = direct.filter((id) => !locked.has(id) || hadDirect.has(id))
      await api.put(`/users/${user.id}`, { group_ids: groupIds, inbound_ids })
      toast.success("线路已保存，节点会自动更新")
      await Promise.all([loadGrants(), onSaved()])
    } catch (err) {
      if (!onAuthError(err)) toast.error(errorText(err, "保存失败"))
    } finally {
      setSaving(false)
    }
  }

  return (
    <form onSubmit={save} className="flex min-h-0 flex-1 flex-col" aria-label="线路授权" noValidate>
      <div className="flex flex-1 flex-col gap-5 overflow-y-auto p-4">
        <LineFields
          idPrefix={`user-${user.id}`}
          groups={groups}
          lines={lines}
          groupIds={groupIds}
          onGroupIds={setGroupIds}
          direct={direct}
          onDirect={setDirect}
        />
      </div>
      <SheetFooter className="flex-row justify-end border-t">
        <Button type="submit" disabled={saving}>
          {saving ? <Spinner data-icon="inline-start" /> : null}
          保存线路
        </Button>
      </SheetFooter>
    </form>
  )
}
