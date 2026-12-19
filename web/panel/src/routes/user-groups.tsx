import * as React from "react"
import { MoreHorizontalIcon, PencilIcon, PlusIcon, RefreshCwIcon, Trash2Icon, UserMinusIcon, UsersRoundIcon } from "lucide-react"
import { toast } from "sonner"

import { useConfirm } from "@/components/confirm"
import { LoadError } from "@/components/load-error"
import { LinePicker } from "@/components/line-picker"
import { Page, PageHeader, TableFrame } from "@/components/page"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  Combobox,
  ComboboxChip,
  ComboboxChips,
  ComboboxChipsInput,
  ComboboxContent,
  ComboboxEmpty,
  ComboboxItem,
  ComboboxList,
  ComboboxValue,
  useComboboxAnchor,
} from "@/components/ui/combobox"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty"
import { Field, FieldDescription, FieldError, FieldGroup, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Sheet, SheetContent, SheetDescription, SheetFooter, SheetHeader, SheetTitle } from "@/components/ui/sheet"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import { type Line, useLines } from "@/lib/lines"
import type { User, UserGroup, UserGroupMember, UserGroupMembersResponse, UserGroupsResponse, UsersResponse } from "@/lib/types"

const splitIds = (s: string) => s.split(",").filter(Boolean)

export default function UserGroupsPage() {
  const onAuthError = useAuthErrorHandler()
  const confirm = useConfirm()
  const { lines } = useLines()
  const [groups, setGroups] = React.useState<UserGroup[] | null>(null)
  const [loadError, setLoadError] = React.useState<string | null>(null)
  const [editing, setEditing] = React.useState<{ group: UserGroup | null; tab: "settings" | "members" } | null>(null)

  const load = React.useCallback(async () => {
    try {
      const r = await api.get<UserGroupsResponse>("/user-groups")
      setGroups(r.user_groups)
      setLoadError(null)
    } catch (e) {
      if (!onAuthError(e)) setLoadError(e instanceof Error ? e.message : "加载失败")
    }
  }, [onAuthError])

  React.useEffect(() => {
    load()
  }, [load])

  async function resync(g: UserGroup) {
    try {
      const r = await api.post<{ synced_members: number; affected_nodes: string[] }>(`/user-groups/${g.id}/sync`, {})
      toast.success(`已按「${g.name}」重新授权 ${r.synced_members} 个成员`)
    } catch (e) {
      if (!onAuthError(e)) toast.error(e instanceof Error ? e.message : "同步失败")
    }
  }

  function remove(g: UserGroup) {
    const n = splitIds(g.inbound_ids).length
    confirm({
      title: `删除用户组「${g.name}」？`,
      description: `${g.member_count ?? 0} 个成员会失去来自这个组的 ${n} 条线路。用户本身不会被删除。`,
      confirmText: "删除用户组",
      destructive: true,
      onConfirm: async () => {
        await api.del(`/user-groups/${g.id}`)
        toast.success(`已删除「${g.name}」`)
        await load()
      },
    })
  }

  return (
    <Page>
      <PageHeader
        title="用户组"
        description="组里的线路会授权给每个成员；改了组的线路，成员会立即同步。"
        actions={
          <Button onClick={() => setEditing({ group: null, tab: "settings" })}>
            <PlusIcon data-icon="inline-start" />
            新建用户组
          </Button>
        }
      />

      {loadError && groups === null ? (
        <LoadError message={loadError} onRetry={load} />
      ) : groups === null ? (
        <TableFrame>
          <div className="flex flex-col gap-3 p-4">
            {Array.from({ length: 3 }, (_, i) => (
              <Skeleton key={i} className="h-8 w-full" />
            ))}
          </div>
        </TableFrame>
      ) : groups.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <UsersRoundIcon />
            </EmptyMedia>
            <EmptyTitle>还没有用户组</EmptyTitle>
            <EmptyDescription>把一组线路打包，加入组的用户自动获得这些线路。</EmptyDescription>
          </EmptyHeader>
          <EmptyContent>
            <Button onClick={() => setEditing({ group: null, tab: "settings" })}>
              <PlusIcon data-icon="inline-start" />
              新建用户组
            </Button>
          </EmptyContent>
        </Empty>
      ) : (
        <TableFrame>
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>名称</TableHead>
                <TableHead className="text-right">线路</TableHead>
                <TableHead className="text-right">成员</TableHead>
                <TableHead className="w-12">
                  <span className="sr-only">操作</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {groups.map((g) => (
                <TableRow key={g.id}>
                  <TableCell>
                    <button
                      type="button"
                      className="text-left font-medium underline-offset-4 hover:underline focus-visible:underline focus-visible:outline-none"
                      onClick={() => setEditing({ group: g, tab: "settings" })}
                    >
                      {g.name}
                    </button>
                    {g.remark ? <div className="text-sm text-muted-foreground">{g.remark}</div> : null}
                  </TableCell>
                  <TableCell className="text-right tabular-nums">{splitIds(g.inbound_ids).length} 条</TableCell>
                  <TableCell className="text-right tabular-nums">
                    <button
                      type="button"
                      className="underline-offset-4 hover:underline"
                      onClick={() => setEditing({ group: g, tab: "members" })}
                    >
                      {g.member_count ?? 0} 人
                    </button>
                  </TableCell>
                  <TableCell>
                    <DropdownMenu>
                      <DropdownMenuTrigger render={<Button variant="ghost" size="icon-sm" aria-label={`${g.name} 的更多操作`} />}>
                        <MoreHorizontalIcon />
                      </DropdownMenuTrigger>
                      <DropdownMenuContent align="end" className="w-44">
                        <DropdownMenuItem onClick={() => setEditing({ group: g, tab: "settings" })}>
                          <PencilIcon />
                          编辑
                        </DropdownMenuItem>
                        <DropdownMenuItem onClick={() => setEditing({ group: g, tab: "members" })}>
                          <UsersRoundIcon />
                          管理成员
                        </DropdownMenuItem>
                        <DropdownMenuItem onClick={() => resync(g)}>
                          <RefreshCwIcon />
                          重新同步授权
                        </DropdownMenuItem>
                        <DropdownMenuSeparator />
                        <DropdownMenuItem variant="destructive" onClick={() => remove(g)}>
                          <Trash2Icon />
                          删除
                        </DropdownMenuItem>
                      </DropdownMenuContent>
                    </DropdownMenu>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </TableFrame>
      )}

      <GroupSheet
        state={editing}
        lines={lines}
        onOpenChange={(open) => !open && setEditing(null)}
        onTab={(tab) => setEditing((e) => (e ? { ...e, tab } : e))}
        onSaved={async (g) => {
          await load()
          // 新建后直接切到成员页，方便接着加人
          setEditing((e) => (e && !e.group ? { group: g, tab: "members" } : e))
        }}
      />
    </Page>
  )
}

function GroupSheet({
  state,
  lines,
  onOpenChange,
  onTab,
  onSaved,
}: {
  state: { group: UserGroup | null; tab: "settings" | "members" } | null
  lines: Line[]
  onOpenChange: (open: boolean) => void
  onTab: (tab: "settings" | "members") => void
  onSaved: (g: UserGroup) => Promise<void>
}) {
  const group = state?.group ?? null
  return (
    <Sheet open={!!state} onOpenChange={onOpenChange}>
      <SheetContent className="gap-0 data-[side=right]:w-full data-[side=right]:sm:max-w-xl">
        <SheetHeader className="border-b">
          <SheetTitle>{group ? group.name : "新建用户组"}</SheetTitle>
          <SheetDescription>{group ? "改线路后会立即同步给所有成员。" : "先填名称和线路，保存后再加成员。"}</SheetDescription>
        </SheetHeader>
        {state ? (
          <Tabs value={state.tab} onValueChange={(v) => onTab(v as "settings" | "members")} className="min-h-0 flex-1 gap-0">
            <TabsList variant="line" className="w-full justify-start border-b px-4">
              <TabsTrigger value="settings" className="flex-none">
                设置
              </TabsTrigger>
              <TabsTrigger value="members" className="flex-none" disabled={!group}>
                成员{group ? ` ${group.member_count ?? 0}` : ""}
              </TabsTrigger>
            </TabsList>
            <TabsContent value="settings" className="flex min-h-0 flex-1 flex-col">
              <GroupForm key={group?.id ?? "new"} group={group} lines={lines} onSaved={onSaved} />
            </TabsContent>
            <TabsContent value="members" className="min-h-0 flex-1 overflow-y-auto">
              {group ? <Members group={group} onChanged={() => onSaved(group)} /> : null}
            </TabsContent>
          </Tabs>
        ) : null}
      </SheetContent>
    </Sheet>
  )
}

function GroupForm({ group, lines, onSaved }: { group: UserGroup | null; lines: Line[]; onSaved: (g: UserGroup) => Promise<void> }) {
  const onAuthError = useAuthErrorHandler()
  const [name, setName] = React.useState(group?.name ?? "")
  const [remark, setRemark] = React.useState(group?.remark ?? "")
  const [ids, setIds] = React.useState<string[]>(group ? splitIds(group.inbound_ids) : [])
  const [nameError, setNameError] = React.useState<string | null>(null)
  const [saving, setSaving] = React.useState(false)
  const nameRef = React.useRef<HTMLInputElement>(null)

  async function submit(e: React.FormEvent) {
    e.preventDefault()
    if (!name.trim()) {
      setNameError("请填写名称")
      nameRef.current?.focus()
      return
    }
    setSaving(true)
    try {
      const body = { name: name.trim(), remark: remark.trim(), inbound_ids: ids.join(",") }
      const saved = group ? await api.put<UserGroup>(`/user-groups/${group.id}`, body) : await api.post<UserGroup>("/user-groups", body)
      toast.success(group ? "已保存，成员的线路已同步" : `已创建「${saved.name}」`)
      await onSaved(saved)
    } catch (err) {
      if (!onAuthError(err)) toast.error(err instanceof Error ? err.message : "保存失败")
    } finally {
      setSaving(false)
    }
  }

  return (
    <form onSubmit={submit} className="flex min-h-0 flex-1 flex-col" aria-label="用户组设置" noValidate>
      <div className="flex-1 overflow-y-auto p-4">
        <FieldGroup>
          <Field data-invalid={!!nameError || undefined}>
            <FieldLabel htmlFor="group-name">
              名称 <span className="text-destructive" aria-hidden>*</span>
            </FieldLabel>
            <Input
              ref={nameRef}
              id="group-name"
              name="name"
              required
              autoComplete="off"
              value={name}
              aria-invalid={!!nameError || undefined}
              aria-describedby={nameError ? "group-name-error" : undefined}
              onChange={(e) => {
                setName(e.target.value)
                if (nameError) setNameError(null)
              }}
            />
            {nameError ? <FieldError id="group-name-error">{nameError}</FieldError> : null}
          </Field>
          <Field>
            <FieldLabel htmlFor="group-remark">备注</FieldLabel>
            <Input id="group-remark" name="remark" autoComplete="off" value={remark} onChange={(e) => setRemark(e.target.value)} />
          </Field>
          <Field>
            <FieldLabel htmlFor="group-lines">线路</FieldLabel>
            <FieldDescription>成员会获得这里勾选的全部线路。</FieldDescription>
            <LinePicker id="group-lines" lines={lines} value={ids} onChange={setIds} />
          </Field>
        </FieldGroup>
      </div>
      <SheetFooter className="flex-row justify-end border-t">
        <Button type="submit" disabled={saving}>
          {saving ? <Spinner data-icon="inline-start" /> : null}
          {group ? "保存" : "创建用户组"}
        </Button>
      </SheetFooter>
    </form>
  )
}

function Members({ group, onChanged }: { group: UserGroup; onChanged: () => void }) {
  const onAuthError = useAuthErrorHandler()
  const confirm = useConfirm()
  const [members, setMembers] = React.useState<UserGroupMember[] | null>(null)
  const [users, setUsers] = React.useState<User[]>([])
  const [picked, setPicked] = React.useState<User[]>([])
  const [adding, setAdding] = React.useState(false)
  const anchor = useComboboxAnchor()

  const load = React.useCallback(async () => {
    try {
      const [m, u] = await Promise.all([
        api.get<UserGroupMembersResponse>(`/user-groups/${group.id}/members`),
        api.get<UsersResponse>("/users?limit=1000"),
      ])
      setMembers(m.members)
      setUsers(u.users.filter((x) => !x.is_admin))
    } catch (e) {
      if (!onAuthError(e)) toast.error(e instanceof Error ? e.message : "加载成员失败")
      setMembers((m) => m ?? [])
    }
  }, [group.id, onAuthError])

  React.useEffect(() => {
    load()
  }, [load])

  const memberIds = new Set(members?.map((m) => m.user_id))
  const candidates = users.filter((u) => !memberIds.has(u.id))

  async function add() {
    if (!picked.length) return
    setAdding(true)
    try {
      for (const u of picked) await api.post(`/user-groups/${group.id}/members`, { user_id: u.id })
      toast.success(`已加入 ${picked.length} 人`)
      setPicked([])
      await load()
      onChanged()
    } catch (e) {
      if (!onAuthError(e)) toast.error(e instanceof Error ? e.message : "添加失败")
    } finally {
      setAdding(false)
    }
  }

  function removeMember(m: UserGroupMember) {
    confirm({
      title: `把 ${m.username} 移出「${group.name}」？`,
      description: "这个用户会失去来自本组的线路；单独给他开的线路不受影响。",
      confirmText: "移出",
      destructive: true,
      onConfirm: async () => {
        await api.del(`/user-groups/${group.id}/members/${m.user_id}`)
        toast.success(`已移出 ${m.username}`)
        await load()
        onChanged()
      },
    })
  }

  return (
    <div className="flex flex-col gap-4 p-4">
      <Field>
        <FieldLabel htmlFor="group-add-members">添加成员</FieldLabel>
        <div className="flex items-start gap-2">
          <Combobox
            multiple
            autoHighlight
            items={candidates}
            itemToStringLabel={(u: User) => u.username}
            itemToStringValue={(u: User) => u.id}
            isItemEqualToValue={(a: User, b: User) => a.id === b.id}
            value={picked}
            onValueChange={(v) => setPicked(v as User[])}
          >
            <ComboboxChips ref={anchor} className="flex-1">
              <ComboboxValue>
                {(values: User[]) => (
                  <>
                    {values.map((u) => (
                      <ComboboxChip key={u.id}>{u.username}</ComboboxChip>
                    ))}
                    <ComboboxChipsInput id="group-add-members" placeholder={values.length ? "" : "搜索用户名"} />
                  </>
                )}
              </ComboboxValue>
            </ComboboxChips>
            <ComboboxContent anchor={anchor}>
              <ComboboxEmpty>没有可添加的用户</ComboboxEmpty>
              <ComboboxList>
                {(u: User) => (
                  <ComboboxItem key={u.id} value={u}>
                    {u.username}
                  </ComboboxItem>
                )}
              </ComboboxList>
            </ComboboxContent>
          </Combobox>
          <Button type="button" onClick={add} disabled={!picked.length || adding}>
            {adding ? <Spinner data-icon="inline-start" /> : null}
            加入
          </Button>
        </div>
      </Field>

      {members === null ? (
        <div className="flex flex-col gap-2">
          {Array.from({ length: 4 }, (_, i) => (
            <Skeleton key={i} className="h-9 w-full" />
          ))}
        </div>
      ) : members.length === 0 ? (
        <p className="py-6 text-center text-sm text-muted-foreground">这个组还没有成员</p>
      ) : (
        <ul className="divide-y rounded-lg border" aria-label="成员">
          {members.map((m) => (
            <li key={m.user_id} className="flex items-center gap-2 px-3 py-2 text-sm">
              <span className="min-w-0 flex-1 truncate">{m.username}</span>
              <Button variant="ghost" size="icon-sm" aria-label={`移出 ${m.username}`} title="移出" onClick={() => removeMember(m)}>
                <UserMinusIcon />
              </Button>
            </li>
          ))}
        </ul>
      )}
      {members?.length ? (
        <p className="text-xs text-muted-foreground">
          共 <Badge variant="secondary">{members.length}</Badge> 人
        </p>
      ) : null}
    </div>
  )
}
