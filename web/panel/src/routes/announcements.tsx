import * as React from "react"
import { MegaphoneIcon, MegaphoneOffIcon, MoreHorizontalIcon, PencilIcon, PinIcon, PlusIcon, Trash2Icon } from "lucide-react"
import { toast } from "sonner"

import { useConfirm } from "@/components/confirm"
import { LoadError } from "@/components/load-error"
import { Page, PageHeader, TableFrame } from "@/components/page"
import { StatusBadge } from "@/components/status-badge"
import { Markdown, MarkdownEditor } from "@/components/support/markdown"
import { Button } from "@/components/ui/button"
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { Checkbox } from "@/components/ui/checkbox"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty"
import { Field, FieldContent, FieldDescription, FieldError, FieldGroup, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Sheet, SheetContent, SheetDescription, SheetFooter, SheetHeader, SheetTitle } from "@/components/ui/sheet"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import { formatDate, formatDateTime } from "@/lib/format"

/** 后端 `Announcement`（crates/panel/src/http/announcements.rs）。 */
type Announcement = {
  id: string
  title: string
  /** Markdown */
  content: string
  /** 当前公告：同时只有一条，显示在用户自助页顶部；其余都在「历史公告」里 */
  enabled: boolean
  created_at: string
  updated_at: string
}

/** 从旧库迁来的空时间是 0001 年，当作没有。 */
const when = (v: string) => (v.startsWith("0001-") ? null : v)
const titleOf = (a: Announcement) => a.title.trim() || "无标题"

export default function AnnouncementsPage() {
  const onAuthError = useAuthErrorHandler()
  const confirm = useConfirm()
  const [list, setList] = React.useState<Announcement[] | null>(null)
  const [loadError, setLoadError] = React.useState<string | null>(null)
  /** null：抽屉关闭；{ ann: null }：新建 */
  const [editing, setEditing] = React.useState<{ ann: Announcement | null } | null>(null)

  const load = React.useCallback(async () => {
    try {
      const r = await api.get<{ announcements: Announcement[] | null }>("/announcements")
      setList(r.announcements ?? [])
      setLoadError(null)
    } catch (e) {
      if (!onAuthError(e)) setLoadError(e instanceof Error ? e.message : "加载失败")
    }
  }, [onAuthError])

  React.useEffect(() => {
    load()
  }, [load])

  const current = list?.find((a) => a.enabled) ?? null
  const history = list?.filter((a) => !a.enabled) ?? []

  async function activate(a: Announcement) {
    try {
      await api.post(`/announcements/${a.id}/activate`, {})
      toast.success(`「${titleOf(a)}」已设为当前公告`)
      await load()
    } catch (e) {
      if (!onAuthError(e)) toast.error(e instanceof Error ? e.message : "操作失败")
    }
  }

  async function disable(a: Announcement) {
    try {
      await api.post(`/announcements/${a.id}/disable`, {})
      toast.success(`「${titleOf(a)}」已转为历史公告`)
      await load()
    } catch (e) {
      if (!onAuthError(e)) toast.error(e instanceof Error ? e.message : "操作失败")
    }
  }

  function remove(a: Announcement) {
    confirm({
      title: `删除公告「${titleOf(a)}」？`,
      description: a.enabled
        ? "这是当前公告，删除后用户自助页顶部不再显示公告。删除后无法恢复。"
        : "用户在自助页的历史公告里也看不到它了。删除后无法恢复。",
      confirmText: "删除公告",
      destructive: true,
      onConfirm: async () => {
        await api.del(`/announcements/${a.id}`)
        toast.success(`已删除「${titleOf(a)}」`)
        await load()
      },
    })
  }

  const newButton = (
    <Button onClick={() => setEditing({ ann: null })}>
      <PlusIcon data-icon="inline-start" />
      新建公告
    </Button>
  )

  return (
    <Page>
      <PageHeader
        title="公告"
        description="当前公告显示在用户自助页顶部，同时只有一条；其余公告收在自助页的「历史公告」里，删除后用户才看不到。"
        actions={newButton}
      />

      {loadError && list === null ? (
        <LoadError message={loadError} onRetry={load} />
      ) : list === null ? (
        <div className="flex flex-col gap-4">
          <Skeleton className="h-36 w-full rounded-xl" />
          <TableFrame>
            <div className="flex flex-col gap-3 p-4">
              {Array.from({ length: 3 }, (_, i) => (
                <Skeleton key={i} className="h-8 w-full" />
              ))}
            </div>
          </TableFrame>
        </div>
      ) : list.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <MegaphoneIcon />
            </EmptyMedia>
            <EmptyTitle>还没有公告</EmptyTitle>
            <EmptyDescription>发布的公告会显示在用户自助页顶部，支持 Markdown。</EmptyDescription>
          </EmptyHeader>
          <EmptyContent>{newButton}</EmptyContent>
        </Empty>
      ) : (
        <>
          <section aria-labelledby="ann-current" className="flex flex-col gap-3">
            <h2 id="ann-current" className="text-sm font-medium text-muted-foreground">
              当前公告
            </h2>
            {current ? (
              <Card>
                <CardHeader>
                  <CardTitle className="flex flex-wrap items-center gap-x-3 gap-y-1">
                    <span className="min-w-0 wrap-break-word">{titleOf(current)}</span>
                    <StatusBadge tone="success">置顶中</StatusBadge>
                  </CardTitle>
                  <CardDescription>
                    <span title={formatDateTime(when(current.created_at))}>发布于 {formatDate(when(current.created_at))}</span>
                  </CardDescription>
                  <CardAction className="flex items-center gap-1">
                    <Button variant="outline" size="sm" onClick={() => setEditing({ ann: current })}>
                      <PencilIcon data-icon="inline-start" />
                      编辑
                    </Button>
                    <DropdownMenu>
                      <DropdownMenuTrigger
                        render={<Button variant="ghost" size="icon-sm" aria-label={`${titleOf(current)} 的更多操作`} />}
                      >
                        <MoreHorizontalIcon />
                      </DropdownMenuTrigger>
                      <DropdownMenuContent align="end" className="w-44">
                        <DropdownMenuItem onClick={() => disable(current)}>
                          <MegaphoneOffIcon />
                          转为历史公告
                        </DropdownMenuItem>
                        <DropdownMenuSeparator />
                        <DropdownMenuItem variant="destructive" onClick={() => remove(current)}>
                          <Trash2Icon />
                          删除
                        </DropdownMenuItem>
                      </DropdownMenuContent>
                    </DropdownMenu>
                  </CardAction>
                </CardHeader>
                <CardContent>
                  {current.content.trim() ? (
                    <Markdown source={current.content} />
                  ) : (
                    <p className="text-sm text-muted-foreground">没有正文</p>
                  )}
                </CardContent>
              </Card>
            ) : (
              <div className="rounded-xl border border-dashed px-4 py-6 text-center text-sm text-muted-foreground">
                没有当前公告，用户自助页顶部不显示公告。在下面选一条「设为当前公告」，或新建一条。
              </div>
            )}
          </section>

          <section aria-labelledby="ann-history" className="flex flex-col gap-3">
            <h2 id="ann-history" className="text-sm font-medium text-muted-foreground">
              历史公告 {history.length ? <span className="tabular-nums">· {history.length}</span> : null}
            </h2>
            {history.length === 0 ? (
              <p className="rounded-xl border px-4 py-6 text-center text-sm text-muted-foreground">没有历史公告</p>
            ) : (
              <TableFrame>
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>标题</TableHead>
                      <TableHead className="w-32">发布时间</TableHead>
                      <TableHead className="w-12">
                        <span className="sr-only">操作</span>
                      </TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {history.map((a) => (
                      <TableRow key={a.id}>
                        <TableCell className="max-w-0 whitespace-normal">
                          <button
                            type="button"
                            className={
                              "text-left font-medium underline-offset-4 hover:underline focus-visible:underline focus-visible:outline-none" +
                              (a.title.trim() ? "" : " text-muted-foreground")
                            }
                            onClick={() => setEditing({ ann: a })}
                          >
                            {titleOf(a)}
                          </button>
                          {a.content.trim() ? (
                            <div className="truncate text-sm text-muted-foreground">{excerpt(a.content)}</div>
                          ) : null}
                        </TableCell>
                        <TableCell className="text-muted-foreground tabular-nums">
                          <span title={formatDateTime(when(a.created_at))}>{formatDate(when(a.created_at))}</span>
                        </TableCell>
                        <TableCell>
                          <DropdownMenu>
                            <DropdownMenuTrigger
                              render={<Button variant="ghost" size="icon-sm" aria-label={`${titleOf(a)} 的更多操作`} />}
                            >
                              <MoreHorizontalIcon />
                            </DropdownMenuTrigger>
                            <DropdownMenuContent align="end" className="w-44">
                              <DropdownMenuItem onClick={() => setEditing({ ann: a })}>
                                <PencilIcon />
                                编辑
                              </DropdownMenuItem>
                              <DropdownMenuItem onClick={() => activate(a)}>
                                <PinIcon />
                                设为当前公告
                              </DropdownMenuItem>
                              <DropdownMenuSeparator />
                              <DropdownMenuItem variant="destructive" onClick={() => remove(a)}>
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
          </section>
        </>
      )}

      <AnnouncementSheet
        state={editing}
        current={current}
        onClose={() => setEditing(null)}
        onSaved={async () => {
          setEditing(null)
          await load()
        }}
      />
    </Page>
  )
}

/** 列表里的一行摘要：去掉常见 Markdown 记号。 */
function excerpt(md: string) {
  return md
    .replace(/!\[[^\]]*\]\([^)]*\)/g, "")
    .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/^\s{0,3}(#{1,6}|>|[-*+]|\d+\.)\s+/gm, "")
    .replace(/\*\*|__|~~|`/g, "")
    .replace(/\s+/g, " ")
    .trim()
}

function AnnouncementSheet({
  state,
  current,
  onClose,
  onSaved,
}: {
  state: { ann: Announcement | null } | null
  current: Announcement | null
  onClose: () => void
  onSaved: () => Promise<void>
}) {
  const confirm = useConfirm()
  const dirty = React.useRef(false)
  const ann = state?.ann ?? null

  async function requestClose() {
    if (dirty.current) {
      const ok = await confirm({ title: "放弃未保存的修改？", description: "关掉后，这次填写的内容不会保留。", confirmText: "放弃修改", destructive: true })
      if (!ok) return
    }
    dirty.current = false
    onClose()
  }

  return (
    <Sheet open={!!state} onOpenChange={(open) => !open && requestClose()}>
      <SheetContent className="gap-0 data-[side=right]:w-full data-[side=right]:sm:max-w-xl">
        <SheetHeader className="border-b">
          <SheetTitle>{ann ? "编辑公告" : "新建公告"}</SheetTitle>
          <SheetDescription>
            {ann?.enabled ? "这是当前公告，保存后用户自助页立即更新。" : "正文支持 Markdown，可以切到「预览」看效果。"}
          </SheetDescription>
        </SheetHeader>
        {state ? (
          <AnnouncementForm
            key={ann?.id ?? "new"}
            ann={ann}
            current={current}
            onDirty={(d) => (dirty.current = d)}
            onSaved={async () => {
              dirty.current = false
              await onSaved()
            }}
          />
        ) : null}
      </SheetContent>
    </Sheet>
  )
}

function AnnouncementForm({
  ann,
  current,
  onDirty,
  onSaved,
}: {
  ann: Announcement | null
  current: Announcement | null
  onDirty: (dirty: boolean) => void
  onSaved: () => Promise<void>
}) {
  const onAuthError = useAuthErrorHandler()
  const [title, setTitle] = React.useState(ann?.title ?? "")
  const [content, setContent] = React.useState(ann?.content ?? "")
  // 新建的公告多半是要马上发出去的，默认勾上
  const [makeCurrent, setMakeCurrent] = React.useState(!ann)
  const [contentError, setContentError] = React.useState<string | null>(null)
  const [saving, setSaving] = React.useState(false)
  const contentRef = React.useRef<HTMLTextAreaElement>(null)

  React.useEffect(() => {
    onDirty(title !== (ann?.title ?? "") || content !== (ann?.content ?? ""))
  }, [title, content, ann, onDirty])

  const replaces = current && current.id !== ann?.id ? current : null

  async function submit(e: React.FormEvent) {
    e.preventDefault()
    if (!content.trim()) {
      setContentError("请填写正文")
      contentRef.current?.focus()
      return
    }
    setSaving(true)
    try {
      const body = { title: title.trim(), content }
      const saved = ann ? await api.put<Announcement>(`/announcements/${ann.id}`, body) : await api.post<Announcement>("/announcements", body)
      const activate = makeCurrent && !ann?.enabled
      if (activate) await api.post(`/announcements/${saved.id}/activate`, {})
      toast.success(activate ? `「${titleOf(saved)}」已发布为当前公告` : ann ? "已保存" : `已创建「${titleOf(saved)}」`)
      await onSaved()
    } catch (err) {
      if (!onAuthError(err)) toast.error(err instanceof Error ? err.message : "保存失败")
    } finally {
      setSaving(false)
    }
  }

  return (
    <form onSubmit={submit} className="flex min-h-0 flex-1 flex-col" aria-label="公告内容" noValidate>
      <div className="flex-1 overflow-y-auto p-4">
        <FieldGroup>
          <Field>
            <FieldLabel htmlFor="ann-title">标题</FieldLabel>
            <Input
              id="ann-title"
              name="title"
              autoComplete="off"
              placeholder="留空时用户看到的标题是「公告」"
              value={title}
              onChange={(e) => setTitle(e.target.value)}
            />
          </Field>
          <Field data-invalid={!!contentError || undefined}>
            <FieldLabel htmlFor="ann-content">
              正文 <span className="text-destructive" aria-hidden>*</span>
            </FieldLabel>
            <MarkdownEditor
              id="ann-content"
              name="content"
              required
              textareaRef={contentRef}
              value={content}
              onChange={(v) => {
                setContent(v)
                if (contentError) setContentError(null)
              }}
              invalid={!!contentError}
              describedBy={contentError ? "ann-content-error" : "ann-content-help"}
              placeholder={"例如：\n**12 月 20 日凌晨维护**，香港线路会中断约 10 分钟。"}
              textareaClassName="min-h-60"
            />
            {contentError ? (
              <FieldError id="ann-content-error">{contentError}</FieldError>
            ) : (
              <FieldDescription id="ann-content-help">支持 Markdown：**粗体**、- 列表、[链接](https://…)。</FieldDescription>
            )}
          </Field>
          {ann?.enabled ? null : (
            <Field orientation="horizontal">
              <Checkbox id="ann-make-current" checked={makeCurrent} onCheckedChange={(v) => setMakeCurrent(v === true)} />
              <FieldContent>
                <FieldLabel htmlFor="ann-make-current">保存后设为当前公告</FieldLabel>
                <FieldDescription>
                  {replaces ? `会替换现在的「${titleOf(replaces)}」，它转为历史公告。` : "显示在用户自助页顶部。"}
                  不勾选也会出现在用户的「历史公告」里。
                </FieldDescription>
              </FieldContent>
            </Field>
          )}
        </FieldGroup>
      </div>
      <SheetFooter className="flex-row justify-end border-t">
        <Button type="submit" disabled={saving}>
          {saving ? <Spinner data-icon="inline-start" /> : null}
          {makeCurrent && !ann?.enabled ? "保存并发布" : ann ? "保存" : "创建公告"}
        </Button>
      </SheetFooter>
    </form>
  )
}
