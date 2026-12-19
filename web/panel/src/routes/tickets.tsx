import * as React from "react"
import { useNavigate, useSearch } from "@tanstack/react-router"
import { TICKETS_CHANGED } from "@/components/app-sidebar"
import { ArrowLeftIcon, ImagePlusIcon, LifeBuoyIcon, LockIcon, MessagesSquareIcon, RefreshCwIcon, RotateCcwIcon, SearchIcon, SendIcon } from "lucide-react"
import { toast } from "sonner"

import { LoadError } from "@/components/load-error"
import { Page, PageHeader } from "@/components/page"
import { StatusBadge, type Tone } from "@/components/status-badge"
import { Markdown, MarkdownEditor } from "@/components/support/markdown"
import { Button } from "@/components/ui/button"
import { Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty"
import { InputGroup, InputGroupAddon, InputGroupInput } from "@/components/ui/input-group"
import { Kbd, KbdGroup } from "@/components/ui/kbd"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { AuthError, api } from "@/lib/api"
import { getToken } from "@/lib/auth"
import { formatDateTime, formatRelative } from "@/lib/format"
import { cn } from "@/lib/utils"

// ── 后端类型（crates/panel/src/http/tickets.rs）────────────────────

type Status = "open" | "replied" | "closed"

type Ticket = {
  id: string
  user_id: string
  username: string
  title: string
  status: Status
  created_at: string
  updated_at: string
}

type Message = {
  id: string
  ticket_id: string
  /** Markdown；图片以 `![名字](/v1/uploads/tickets/<stored_name>)` 嵌在里面 */
  content: string
  is_admin: boolean
  created_at: string
}

type TicketImage = {
  id: string
  ticket_id: string
  filename: string
  stored_name: string
  size: number
  created_at: string
}

type Detail = { ticket: Ticket; messages: Message[]; images: TicketImage[] }

// 用户回复 → open，管理员回复 → replied，关闭 → closed，重新打开 → open
const STATUS: Record<Status, { label: string; tone: Tone }> = {
  open: { label: "待处理", tone: "warning" },
  replied: { label: "已回复", tone: "info" },
  closed: { label: "已关闭", tone: "muted" },
}
const statusOf = (s: string) => STATUS[s as Status] ?? { label: s || "未知", tone: "muted" as Tone }

type Filter = Status | "all"

/** 从旧库迁来的空时间是 0001 年，当作没有。 */
const when = (v: string) => (v.startsWith("0001-") ? null : v)

const imageUrl = (img: Pick<TicketImage, "stored_name">) => `/v1/uploads/tickets/${img.stored_name}`

export default function TicketsPage() {
  const onAuthError = useAuthErrorHandler()
  const [tickets, setTickets] = React.useState<Ticket[] | null>(null)
  const [loadError, setLoadError] = React.useState<string | null>(null)
  const [filter, setFilter] = React.useState<Filter | null>(null)
  const [query, setQuery] = React.useState("")
  const search = useSearch({ from: "/panel/tickets" })
  const navigate = useNavigate({ from: "/panel/tickets" })
  const selectedId = search.id ?? null
  const setSelectedId = (id: string | null) => navigate({ search: id ? { id } : {} })
  const [refreshKey, setRefreshKey] = React.useState(0)
  const [refreshing, setRefreshing] = React.useState(false)
  // 每个工单没发出去的回复，切换工单时不丢
  const drafts = React.useRef(new Map<string, string>())
  const loaded = React.useRef(false)

  const load = React.useCallback(async () => {
    try {
      const r = await api.get<{ tickets: Ticket[] | null }>("/tickets")
      const list = r.tickets ?? []
      loaded.current = true
      setTickets(list)
      setLoadError(null)
      // 第一次打开：有待处理的就先看待处理的
      setFilter((f) => f ?? (list.some((t) => t.status === "open") ? "open" : "all"))
    } catch (e) {
      if (onAuthError(e)) return
      const msg = e instanceof Error ? e.message : "加载失败"
      // 已经有列表时只提示，不把列表换成错误页
      if (loaded.current) toast.error(`刷新失败：${msg}`)
      else setLoadError(msg)
    }
  }, [onAuthError])

  React.useEffect(() => {
    load()
  }, [load])

  async function refresh() {
    setRefreshing(true)
    setRefreshKey((k) => k + 1)
    await load()
    setRefreshing(false)
  }

  /** 对话里改了状态或有新回复：同步到列表，按最近更新重新排序。 */
  const onTicket = React.useCallback((t: Ticket) => {
    setTickets((list) =>
      list ? list.map((x) => (x.id === t.id ? t : x)).sort((a, b) => b.updated_at.localeCompare(a.updated_at)) : list
    )
  }, [])

  const counts = React.useMemo(() => {
    const c = { open: 0, replied: 0, closed: 0 }
    for (const t of tickets ?? []) if (t.status in c) c[t.status]++
    return c
  }, [tickets])

  const q = query.trim().toLowerCase()
  const shown = (tickets ?? []).filter(
    (t) => (filter === "all" || filter === null || t.status === filter) && (!q || t.title.toLowerCase().includes(q) || t.username.toLowerCase().includes(q))
  )
  const selected = tickets?.find((t) => t.id === selectedId) ?? null

  return (
    <Page className="h-[calc(100svh-3.5rem)] min-h-[34rem] flex-none">
      <PageHeader
        title="工单"
        description="用户在自助页提交问题；你回复后状态变为「已回复」，用户再回复会回到「待处理」。"
        actions={
          tickets?.length ? (
            <Button variant="outline" onClick={refresh} disabled={refreshing}>
              {refreshing ? <Spinner data-icon="inline-start" /> : <RefreshCwIcon data-icon="inline-start" />}
              刷新
            </Button>
          ) : null
        }
      />

      {loadError && tickets === null ? (
        <LoadError message={loadError} onRetry={load} />
      ) : tickets?.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <LifeBuoyIcon />
            </EmptyMedia>
            <EmptyTitle>还没有工单</EmptyTitle>
            <EmptyDescription>用户在自助页提交的工单会出现在这里。</EmptyDescription>
          </EmptyHeader>
        </Empty>
      ) : (
        <div className="grid min-h-0 flex-1 grid-rows-[minmax(0,1fr)] overflow-hidden rounded-xl border bg-card lg:grid-cols-[22rem_minmax(0,1fr)]">
          <aside aria-label="工单列表" className={cn("flex min-h-0 flex-col lg:border-r", selectedId && "max-lg:hidden")}>
            <div className="flex flex-col gap-2 border-b p-3">
              <InputGroup>
                <InputGroupAddon>
                  <SearchIcon />
                </InputGroupAddon>
                <InputGroupInput
                  type="search"
                  aria-label="搜索工单"
                  placeholder="搜索标题或用户名"
                  autoComplete="off"
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                />
              </InputGroup>
              <ToggleGroup
                aria-label="按状态筛选"
                variant="outline"
                size="sm"
                spacing={0}
                className="w-full"
                value={filter ? [filter] : []}
                onValueChange={(v) => v[0] && setFilter(v[0] as Filter)}
              >
                {(["open", "replied", "closed"] as const).map((s) => (
                  <ToggleGroupItem key={s} value={s} className="flex-1">
                    {STATUS[s].label}
                    {s !== "closed" && counts[s] ? <span className="text-muted-foreground tabular-nums">{counts[s]}</span> : null}
                  </ToggleGroupItem>
                ))}
                <ToggleGroupItem value="all" className="flex-1">
                  全部
                </ToggleGroupItem>
              </ToggleGroup>
            </div>

            <div className="min-h-0 flex-1 overflow-y-auto">
              {tickets === null ? (
                <div className="flex flex-col gap-4 p-4" aria-hidden>
                  {Array.from({ length: 5 }, (_, i) => (
                    <div key={i} className="flex flex-col gap-2">
                      <Skeleton className="h-4 w-3/4" />
                      <Skeleton className="h-3 w-1/3" />
                    </div>
                  ))}
                </div>
              ) : shown.length === 0 ? (
                <div className="flex flex-col items-center gap-3 px-4 py-10 text-center text-sm text-muted-foreground">
                  {q ? `没有匹配「${query.trim()}」的工单` : filter && filter !== "all" ? `没有${STATUS[filter].label}的工单` : "没有工单"}
                  {filter !== "all" ? (
                    <Button variant="outline" size="sm" onClick={() => setFilter("all")}>
                      查看全部工单
                    </Button>
                  ) : null}
                </div>
              ) : (
                <ul className="divide-y">
                  {shown.map((t) => {
                    const st = statusOf(t.status)
                    const active = t.id === selectedId
                    return (
                      <li key={t.id}>
                        <button
                          type="button"
                          aria-current={active ? "true" : undefined}
                          onClick={() => setSelectedId(t.id)}
                          className={cn(
                            "flex w-full flex-col gap-1 px-4 py-3 text-left outline-none hover:bg-muted/50 focus-visible:bg-muted focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:ring-inset",
                            active && "bg-muted hover:bg-muted"
                          )}
                        >
                          <span className="flex items-baseline gap-2">
                            <span className="min-w-0 flex-1 truncate font-medium">{t.title || "无标题"}</span>
                            <time
                              dateTime={t.updated_at}
                              title={`最后更新 ${formatDateTime(when(t.updated_at))}`}
                              className="shrink-0 text-xs text-muted-foreground"
                            >
                              {formatRelative(when(t.updated_at))}
                            </time>
                          </span>
                          <span className="flex min-w-0 items-center gap-3">
                            <StatusBadge tone={st.tone} className="text-xs">
                              {st.label}
                            </StatusBadge>
                            <span className="truncate text-sm text-muted-foreground">{t.username}</span>
                          </span>
                        </button>
                      </li>
                    )
                  })}
                </ul>
              )}
            </div>
          </aside>

          <section aria-label="工单对话" className={cn("flex min-h-0 min-w-0 flex-col", !selectedId && "max-lg:hidden")}>
            {selected ? (
              <Conversation
                key={selected.id}
                summary={selected}
                refreshKey={refreshKey}
                onTicket={onTicket}
                onBack={() => setSelectedId(null)}
                draft={drafts.current.get(selected.id) ?? ""}
                onDraft={(v) => (v ? drafts.current.set(selected.id, v) : drafts.current.delete(selected.id))}
              />
            ) : (
              <Empty className="flex-1">
                <EmptyHeader>
                  <EmptyMedia variant="icon">
                    <MessagesSquareIcon />
                  </EmptyMedia>
                  <EmptyTitle>选择一个工单</EmptyTitle>
                  <EmptyDescription>在左侧选择工单，查看对话并回复。</EmptyDescription>
                </EmptyHeader>
              </Empty>
            )}
          </section>
        </div>
      )}
    </Page>
  )
}

// ── 对话 ─────────────────────────────────────────────────────────

function Conversation({
  summary,
  refreshKey,
  onTicket,
  onBack,
  draft,
  onDraft,
}: {
  summary: Ticket
  refreshKey: number
  onTicket: (t: Ticket) => void
  onBack: () => void
  draft: string
  onDraft: (v: string) => void
}) {
  const onAuthError = useAuthErrorHandler()
  const id = summary.id
  const [detail, setDetail] = React.useState<Detail | null>(null)
  const [error, setError] = React.useState<string | null>(null)
  const [busy, setBusy] = React.useState(false)
  const logRef = React.useRef<HTMLDivElement>(null)
  // 停在底部时，新消息和后加载出来的图片都保持贴底
  const stick = React.useRef(true)

  const load = React.useCallback(async () => {
    try {
      const d = await api.get<Detail>(`/tickets/${id}`)
      setDetail({ ticket: d.ticket, messages: d.messages ?? [], images: d.images ?? [] })
      setError(null)
      onTicket(d.ticket)
    } catch (e) {
      if (!onAuthError(e)) setError(e instanceof Error ? e.message : "加载失败")
    }
  }, [id, onAuthError, onTicket])

  React.useEffect(() => {
    load()
  }, [load, refreshKey])

  const toBottom = React.useCallback(() => {
    const el = logRef.current
    if (el && stick.current) el.scrollTop = el.scrollHeight
  }, [])

  React.useLayoutEffect(toBottom, [detail?.messages.length, toBottom])

  React.useEffect(() => {
    const el = logRef.current
    if (!el) return
    // 图片的 load 事件不冒泡，在捕获阶段接
    el.addEventListener("load", toBottom, true)
    return () => el.removeEventListener("load", toBottom, true)
  }, [toBottom])

  const ticket = detail?.ticket ?? summary
  const st = statusOf(ticket.status)
  const closed = ticket.status === "closed"

  async function setStatus(action: "close" | "reopen") {
    setBusy(true)
    try {
      await api.post(`/tickets/${id}/${action}`, {})
      window.dispatchEvent(new Event(TICKETS_CHANGED))
      const t: Ticket = { ...ticket, status: action === "close" ? "closed" : "open", updated_at: new Date().toISOString() }
      setDetail((d) => (d ? { ...d, ticket: t } : d))
      onTicket(t)
      toast.success(action === "close" ? "已关闭工单，用户不能再回复" : "已重新打开工单")
    } catch (e) {
      if (!onAuthError(e)) toast.error(e instanceof Error ? e.message : "操作失败")
    } finally {
      setBusy(false)
    }
  }

  // 没出现在任何消息里的图片（上传了但没发出去的），单独列出来，免得漏看
  const orphans = detail ? detail.images.filter((img) => !detail.messages.some((m) => m.content.includes(img.stored_name))) : []

  return (
    <>
      <header className="flex flex-wrap items-start gap-x-3 gap-y-2 border-b px-3 py-3 sm:px-4">
        <Button variant="ghost" size="icon-sm" className="lg:hidden" aria-label="返回工单列表" onClick={onBack}>
          <ArrowLeftIcon />
        </Button>
        <div className="min-w-0 flex-1">
          <h2 className="line-clamp-2 font-medium wrap-break-word">{ticket.title || "无标题"}</h2>
          <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-sm text-muted-foreground">
            <StatusBadge tone={st.tone}>{st.label}</StatusBadge>
            <span>{ticket.username}</span>
            <span title={formatDateTime(when(ticket.created_at))}>提交于 {formatRelative(when(ticket.created_at))}</span>
          </div>
        </div>
        {closed ? (
          <Button variant="outline" size="sm" disabled={busy} onClick={() => setStatus("reopen")}>
            {busy ? <Spinner data-icon="inline-start" /> : <RotateCcwIcon data-icon="inline-start" />}
            重新打开
          </Button>
        ) : (
          <Button variant="outline" size="sm" disabled={busy} onClick={() => setStatus("close")}>
            {busy ? <Spinner data-icon="inline-start" /> : <LockIcon data-icon="inline-start" />}
            关闭工单
          </Button>
        )}
      </header>

      <div
        ref={logRef}
        role="log"
        aria-label={`与 ${ticket.username} 的对话`}
        tabIndex={0}
        className="flex min-h-0 flex-1 flex-col gap-5 overflow-y-auto px-3 py-4 outline-none focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:ring-inset sm:px-4"
        onScroll={(e) => {
          const el = e.currentTarget
          stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80
        }}
      >
        {error && !detail ? (
          <LoadError message={error} onRetry={load} />
        ) : !detail ? (
          <div className="flex flex-col gap-5" aria-hidden>
            <Skeleton className="h-20 w-2/3" />
            <Skeleton className="h-14 w-1/2 self-end" />
            <Skeleton className="h-16 w-3/5" />
          </div>
        ) : (
          <>
            {detail.messages.map((m) => (
              <Bubble key={m.id} message={m} username={ticket.username} />
            ))}
            {orphans.length ? (
              <div className="flex flex-col gap-2 rounded-lg border border-dashed p-3">
                <p className="text-xs text-muted-foreground">上传了但没有出现在对话里的图片</p>
                <ul className="flex flex-wrap gap-2">
                  {orphans.map((img) => (
                    <li key={img.id}>
                      <a href={imageUrl(img)} target="_blank" rel="noopener noreferrer" title={img.filename} className="block">
                        <img src={imageUrl(img)} alt={img.filename} className="size-20 rounded-md border object-cover" />
                      </a>
                    </li>
                  ))}
                </ul>
              </div>
            ) : null}
          </>
        )}
      </div>

      {closed ? (
        <p className="border-t bg-muted/40 px-4 py-3 text-sm text-muted-foreground">工单已关闭，用户不能再回复。重新打开后可以继续回复。</p>
      ) : detail ? (
        <Composer
          ticketId={id}
          draft={draft}
          onDraft={onDraft}
          onSent={(m) => {
            stick.current = true
            const t: Ticket = { ...ticket, status: "replied", updated_at: m.created_at }
            setDetail((d) => (d ? { ...d, ticket: t, messages: [...d.messages, m] } : d))
            onTicket(t)
          }}
          onUploaded={(img) => setDetail((d) => (d ? { ...d, images: [...d.images, img] } : d))}
        />
      ) : null}
    </>
  )
}

function Bubble({ message: m, username }: { message: Message; username: string }) {
  const who = m.is_admin ? "管理员" : username
  return (
    <article
      aria-label={`${who}，${formatDateTime(when(m.created_at))}`}
      className={cn("flex max-w-[88%] flex-col gap-1 sm:max-w-[75%]", m.is_admin ? "items-end self-end" : "items-start self-start")}
    >
      <div className="flex items-center gap-2 px-1 text-xs text-muted-foreground">
        <span className="font-medium text-foreground">{who}</span>
        <time dateTime={m.created_at} title={formatDateTime(when(m.created_at))}>
          {formatRelative(when(m.created_at))}
        </time>
      </div>
      <div className={cn("max-w-full rounded-2xl px-3.5 py-2.5", m.is_admin ? "rounded-tr-sm bg-primary/10" : "rounded-tl-sm bg-muted")}>
        <Markdown source={m.content} />
      </div>
    </article>
  )
}

// ── 回复框 ───────────────────────────────────────────────────────

const IMAGE_TYPES = ["image/jpeg", "image/png", "image/gif", "image/webp"]
const MAX_IMAGE_BYTES = 5 << 20
const isMac = typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.userAgent)

/** 后端的英文错误换成中文。 */
function uploadError(msg: string) {
  if (msg.includes("too large")) return "图片不能超过 5 MB"
  if (msg.includes("unsupported")) return "只支持 JPG、PNG、GIF、WebP 图片"
  if (msg.includes("too many")) return "这个工单的图片已达上限（20 张）"
  return msg
}

async function uploadImage(ticketId: string, file: File): Promise<TicketImage> {
  const form = new FormData()
  form.append("file", file)
  const token = getToken()
  // api.ts 固定发 JSON，上传要自己带令牌
  const res = await fetch(`/v1/tickets/${ticketId}/images`, {
    method: "POST",
    headers: token ? { Authorization: `Bearer ${token}` } : {},
    body: form,
  })
  if (res.status === 401) throw new AuthError("未登录，请先登录")
  if (!res.ok) {
    const body = (await res.json().catch(() => ({}))) as { error?: string }
    throw new Error(uploadError(body.error ?? `HTTP ${res.status}`))
  }
  return res.json()
}

function Composer({
  ticketId,
  draft,
  onDraft,
  onSent,
  onUploaded,
}: {
  ticketId: string
  draft: string
  onDraft: (v: string) => void
  onSent: (m: Message) => void
  onUploaded: (img: TicketImage) => void
}) {
  const onAuthError = useAuthErrorHandler()
  const [value, setValue] = React.useState(draft)
  // 上传是异步的，插入图片时要拿最新的内容，不能用闭包里的旧值
  const valueRef = React.useRef(draft)
  const [error, setError] = React.useState<string | null>(null)
  const [sending, setSending] = React.useState(false)
  const [uploading, setUploading] = React.useState(0)
  const formRef = React.useRef<HTMLFormElement>(null)
  const textRef = React.useRef<HTMLTextAreaElement>(null)
  const fileRef = React.useRef<HTMLInputElement>(null)

  function change(v: string) {
    valueRef.current = v
    setValue(v)
    onDraft(v)
    if (error) setError(null)
  }

  /** 在光标处插入（预览标签下没有输入框，就接在末尾）。 */
  function insert(text: string) {
    const prev = valueRef.current
    const ta = textRef.current
    const at = ta ? ta.selectionStart : prev.length
    const end = ta ? ta.selectionEnd : prev.length
    const before = prev.slice(0, at)
    const piece = (before && !before.endsWith("\n") ? "\n" : "") + text + "\n"
    change(before + piece + prev.slice(end))
    if (ta) {
      const caret = at + piece.length
      requestAnimationFrame(() => {
        ta.focus()
        ta.setSelectionRange(caret, caret)
      })
    }
  }

  async function upload(files: File[]) {
    for (const f of files) {
      if (!IMAGE_TYPES.includes(f.type)) {
        toast.error(`${f.name}：只支持 JPG、PNG、GIF、WebP 图片`)
        continue
      }
      if (f.size > MAX_IMAGE_BYTES) {
        toast.error(`${f.name}：图片不能超过 5 MB`)
        continue
      }
      setUploading((n) => n + 1)
      try {
        const img = await uploadImage(ticketId, f)
        onUploaded(img)
        insert(`![${img.filename.replace(/[[\]]/g, " ") || "图片"}](${imageUrl(img)})`)
      } catch (e) {
        if (!onAuthError(e)) toast.error(e instanceof Error ? `${f.name}：${e.message}` : "上传失败")
      } finally {
        setUploading((n) => n - 1)
      }
    }
  }

  async function submit(e: React.FormEvent) {
    e.preventDefault()
    if (sending) return
    if (!value.trim()) {
      setError("请先写回复内容")
      textRef.current?.focus()
      return
    }
    setSending(true)
    try {
      const m = await api.post<Message>(`/tickets/${ticketId}/reply`, { content: value })
      window.dispatchEvent(new Event(TICKETS_CHANGED))
      change("")
      onSent(m)
    } catch (err) {
      if (!onAuthError(err)) toast.error(err instanceof Error ? err.message : "发送失败")
    } finally {
      setSending(false)
    }
  }

  return (
    <form ref={formRef} onSubmit={submit} noValidate aria-label="回复工单" className="flex flex-col gap-1.5 border-t p-3 sm:p-4">
      <label htmlFor="ticket-reply" className="sr-only">
        回复内容
      </label>
      <MarkdownEditor
        id="ticket-reply"
        name="content"
        textareaRef={textRef}
        value={value}
        onChange={change}
        invalid={!!error}
        describedBy={error ? "ticket-reply-error" : undefined}
        placeholder="写回复，支持 Markdown，可以直接粘贴截图"
        textareaClassName="max-h-60 min-h-20 overflow-y-auto"
        onKeyDown={(e) => {
          if (e.key !== "Enter" || !(e.metaKey || e.ctrlKey)) return
          // 输入法还在选词时的回车不算
          if (e.nativeEvent.isComposing || e.keyCode === 229) return
          e.preventDefault()
          formRef.current?.requestSubmit()
        }}
        onPaste={(e) => {
          const files = Array.from(e.clipboardData.files).filter((f) => f.type.startsWith("image/"))
          if (!files.length) return
          e.preventDefault()
          upload(files)
        }}
        actions={
          <Button type="button" variant="ghost" size="xs" disabled={uploading > 0} onClick={() => fileRef.current?.click()}>
            {uploading ? <Spinner data-icon="inline-start" /> : <ImagePlusIcon data-icon="inline-start" />}
            {uploading ? "上传中" : "插入图片"}
          </Button>
        }
        footer={
          <>
            <span className="hidden items-center gap-1.5 text-xs text-muted-foreground sm:inline-flex">
              <KbdGroup>
                <Kbd>{isMac ? "⌘" : "Ctrl"}</Kbd>
                <Kbd>Enter</Kbd>
              </KbdGroup>
              发送
            </span>
            <Button type="submit" size="sm" className="ml-auto" disabled={sending || uploading > 0}>
              {sending ? <Spinner data-icon="inline-start" /> : <SendIcon data-icon="inline-start" />}
              发送回复
            </Button>
          </>
        }
      />
      {error ? (
        <p id="ticket-reply-error" role="alert" className="text-sm text-destructive">
          {error}
        </p>
      ) : null}
      <input
        ref={fileRef}
        type="file"
        accept={IMAGE_TYPES.join(",")}
        multiple
        hidden
        onChange={(e) => {
          const files = Array.from(e.target.files ?? [])
          e.target.value = ""
          if (files.length) upload(files)
        }}
      />
    </form>
  )
}
