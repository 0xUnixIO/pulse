import * as React from "react"
import { LifeBuoyIcon, PlusIcon, SendIcon } from "lucide-react"
import { toast } from "sonner"

import { LoadError } from "@/components/load-error"
import { StatusBadge, type Tone } from "@/components/status-badge"
import { Button } from "@/components/ui/button"
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog"
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty"
import { Field, FieldDescription, FieldError, FieldGroup, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Item, ItemActions, ItemContent, ItemDescription, ItemGroup, ItemTitle } from "@/components/ui/item"
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from "@/components/ui/sheet"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { Textarea } from "@/components/ui/textarea"
import { formatDateTime, formatRelative } from "@/lib/format"
import { renderMarkdown } from "@/lib/markdown"
import { cn } from "@/lib/utils"

import type { PortalApi, Ticket, TicketMessage, TicketStatus } from "./api"
import { Attachments, uploadImages, usePickedImages } from "./attachments"
import { Notice, TOUCH } from "./public-shell"
import { errorText } from "./request"
import { type Resource, useResource } from "./use-resource"

export const TICKET_STATUS: Record<TicketStatus, { label: string; tone: Tone }> = {
  open: { label: "等待客服回复", tone: "info" },
  replied: { label: "客服已回复", tone: "success" },
  closed: { label: "已关闭", tone: "muted" },
}

function statusOf(s: string) {
  return TICKET_STATUS[s as TicketStatus] ?? { label: s, tone: "muted" as Tone }
}

export function TicketsPanel({
  tickets,
  api,
  composing,
  setComposing,
}: {
  tickets: Resource<Ticket[]>
  api: PortalApi
  /** “新建工单”对话框是否打开（页面上别处的“联系客服”也会打开它）。 */
  composing: boolean
  setComposing: (open: boolean) => void
}) {
  const [viewing, setViewing] = React.useState<Ticket | null>(null)

  const list = tickets.data ?? []
  const newButton = (
    <Button size="sm" className={TOUCH} onClick={() => setComposing(true)}>
      <PlusIcon data-icon="inline-start" />
      新建工单
    </Button>
  )

  return (
    <Card>
      <CardHeader>
        <CardTitle>工单</CardTitle>
        <CardDescription>连不上、账户有问题，都可以在这里找客服。</CardDescription>
        {list.length ? <CardAction>{newButton}</CardAction> : null}
      </CardHeader>
      <CardContent>
        {tickets.error && !tickets.data ? (
          <LoadError message={tickets.error.message} onRetry={tickets.reload} />
        ) : !tickets.data ? (
          <div className="flex flex-col gap-2">
            {Array.from({ length: 3 }, (_, i) => (
              <Skeleton key={i} className="h-14 w-full" />
            ))}
          </div>
        ) : list.length === 0 ? (
          <Empty className="border">
            <EmptyHeader>
              <EmptyMedia variant="icon">
                <LifeBuoyIcon />
              </EmptyMedia>
              <EmptyTitle>还没有工单</EmptyTitle>
              <EmptyDescription>遇到问题时新建一个，客服回复后会显示在这里。</EmptyDescription>
            </EmptyHeader>
            <EmptyContent>{newButton}</EmptyContent>
          </Empty>
        ) : (
          <ItemGroup className="gap-2" aria-label="我的工单">
            {list.map((t) => {
              const s = statusOf(t.status)
              return (
                <div key={t.id} role="listitem">
                  <Item
                    variant="outline"
                    className="min-h-14 cursor-pointer text-left hover:bg-muted/50"
                    render={<button type="button" onClick={() => setViewing(t)} />}
                  >
                    <ItemContent className="min-w-0">
                      <ItemTitle className={cn("w-full truncate", t.status === "replied" && "font-semibold")}>{t.title}</ItemTitle>
                      <ItemDescription title={formatDateTime(t.updated_at)}>更新于 {formatRelative(t.updated_at)}</ItemDescription>
                    </ItemContent>
                    <ItemActions>
                      <StatusBadge tone={s.tone} className="text-xs">
                        {s.label}
                      </StatusBadge>
                    </ItemActions>
                  </Item>
                </div>
              )
            })}
          </ItemGroup>
        )}
      </CardContent>

      <NewTicketDialog
        open={composing}
        onOpenChange={setComposing}
        api={api}
        onCreated={(t) => {
          setComposing(false)
          tickets.reload()
          setViewing(t)
        }}
      />

      <Sheet open={!!viewing} onOpenChange={(o) => !o && setViewing(null)}>
        <SheetContent className="gap-0 data-[side=right]:w-full data-[side=right]:sm:max-w-lg">
          {viewing ? <Conversation key={viewing.id} ticket={viewing} api={api} onChanged={tickets.reload} /> : null}
        </SheetContent>
      </Sheet>
    </Card>
  )
}

// ── 新建工单 ────────────────────────────────────────────────────

function NewTicketDialog({
  open,
  onOpenChange,
  api,
  onCreated,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  api: PortalApi
  onCreated: (t: Ticket) => void
}) {
  const [title, setTitle] = React.useState("")
  const [content, setContent] = React.useState("")
  const [errors, setErrors] = React.useState<{ title?: string; content?: string }>({})
  const [saving, setSaving] = React.useState(false)
  const picked = usePickedImages()
  const titleRef = React.useRef<HTMLInputElement>(null)
  const contentRef = React.useRef<HTMLTextAreaElement>(null)

  function reset() {
    setTitle("")
    setContent("")
    setErrors({})
    picked.clear()
  }

  async function submit(e: React.FormEvent) {
    e.preventDefault()
    const next = { title: title.trim() ? undefined : "请写一个标题", content: content.trim() ? undefined : "请描述一下遇到的问题" }
    if (next.title || next.content) {
      setErrors(next)
      ;(next.title ? titleRef : contentRef).current?.focus()
      return
    }
    setSaving(true)
    try {
      const t = await api.createTicket(title.trim(), content.trim())
      if (picked.files.length) {
        const { links, failed } = await uploadImages(api, t.id, picked.files)
        if (links.length) await api.reply(t.id, links.join("\n")).catch(() => failed.push("图片消息发送失败"))
        if (failed.length) toast.warning(`工单已提交，但有图片没传上去：${failed.join("；")}。可以在工单里重新发送。`)
        else toast.success("工单已提交，客服会尽快回复")
      } else {
        toast.success("工单已提交，客服会尽快回复")
      }
      reset()
      onCreated(t)
    } catch (err) {
      toast.error(errorText(err, "提交失败，请重试"))
    } finally {
      setSaving(false)
    }
  }

  return (
    <Dialog open={open} onOpenChange={(o) => !saving && onOpenChange(o)}>
      <DialogContent className="max-h-[90svh] overflow-y-auto sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>新建工单</DialogTitle>
          <DialogDescription>说清楚遇到了什么问题，最好附上截图。</DialogDescription>
        </DialogHeader>
        <form id="new-ticket" onSubmit={submit} noValidate aria-label="新建工单">
          <FieldGroup className="gap-4">
            <Field data-invalid={!!errors.title || undefined}>
              <FieldLabel htmlFor="ticket-title">
                标题 <span className="text-destructive" aria-hidden>*</span>
              </FieldLabel>
              <Input
                ref={titleRef}
                id="ticket-title"
                required
                maxLength={100}
                autoComplete="off"
                placeholder="例如：台湾线路连不上"
                value={title}
                aria-invalid={!!errors.title || undefined}
                aria-describedby={errors.title ? "ticket-title-error" : undefined}
                onChange={(e) => {
                  setTitle(e.target.value)
                  if (errors.title) setErrors((x) => ({ ...x, title: undefined }))
                }}
              />
              {errors.title ? <FieldError id="ticket-title-error">{errors.title}</FieldError> : null}
            </Field>
            <Field data-invalid={!!errors.content || undefined}>
              <FieldLabel htmlFor="ticket-content">
                问题描述 <span className="text-destructive" aria-hidden>*</span>
              </FieldLabel>
              <Textarea
                ref={contentRef}
                id="ticket-content"
                required
                rows={5}
                className="min-h-28"
                placeholder="什么时候开始的、用的哪个客户端和线路、有没有报错…"
                value={content}
                aria-invalid={!!errors.content || undefined}
                aria-describedby={errors.content ? "ticket-content-error" : undefined}
                onChange={(e) => {
                  setContent(e.target.value)
                  if (errors.content) setErrors((x) => ({ ...x, content: undefined }))
                }}
              />
              {errors.content ? <FieldError id="ticket-content-error">{errors.content}</FieldError> : null}
            </Field>
            <Field>
              <FieldLabel>截图</FieldLabel>
              <FieldDescription>可选。支持 JPG、PNG、GIF、WebP，单张不超过 5 MB。</FieldDescription>
              <Attachments picked={picked} disabled={saving} />
            </Field>
          </FieldGroup>
        </form>
        <DialogFooter>
          <Button type="button" variant="outline" className={TOUCH} disabled={saving} onClick={() => onOpenChange(false)}>
            取消
          </Button>
          <Button type="submit" form="new-ticket" className={TOUCH} disabled={saving}>
            {saving ? <Spinner data-icon="inline-start" /> : null}
            提交工单
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

// ── 工单对话 ────────────────────────────────────────────────────

function MessageBody({ content }: { content: string }) {
  // 内容已经过 DOMPurify 清洗（见 @/lib/markdown）
  const html = React.useMemo(() => renderMarkdown(content), [content])
  return (
    <div
      className="prose prose-sm max-w-none break-words dark:prose-invert [&_img]:my-1 [&_img]:max-h-64 [&_img]:cursor-zoom-in [&_img]:rounded-md [&>*:first-child]:mt-0 [&>*:last-child]:mb-0"
      // 点图片在新标签页看原图
      onClick={(e) => {
        if (e.target instanceof HTMLImageElement) window.open(e.target.src, "_blank", "noopener")
      }}
      dangerouslySetInnerHTML={{ __html: html }}
    />
  )
}

function Bubble({ m }: { m: TicketMessage }) {
  const mine = !m.is_admin
  return (
    <li className={cn("flex max-w-[88%] flex-col gap-1", mine ? "items-end self-end" : "items-start self-start")}>
      <p className="text-xs text-muted-foreground">
        {mine ? "我" : "客服"} ·{" "}
        <time dateTime={m.created_at} title={m.created_at}>
          {formatDateTime(m.created_at)}
        </time>
      </p>
      <div className={cn("rounded-2xl px-3 py-2", mine ? "rounded-br-md bg-muted" : "rounded-bl-md border bg-background")}>
        <MessageBody content={m.content} />
      </div>
    </li>
  )
}

function Conversation({ ticket, api, onChanged }: { ticket: Ticket; api: PortalApi; onChanged: () => void }) {
  const detail = useResource(() => api.ticket(ticket.id), ticket.id)
  const t = detail.data?.ticket ?? ticket
  const messages = detail.data?.messages
  const s = statusOf(t.status)
  const scrollRef = React.useRef<HTMLDivElement>(null)

  // 新消息出现时滚到最底下（消息是异步加载的，用不了 scroll-initial-target）
  React.useEffect(() => {
    const el = scrollRef.current
    if (el && messages?.length) el.scrollTop = el.scrollHeight
  }, [messages?.length])

  return (
    <>
      <SheetHeader className="border-b pr-12">
        <SheetTitle className="break-words">{t.title || "工单"}</SheetTitle>
        <SheetDescription className="flex flex-wrap items-center gap-x-3 gap-y-1">
          <StatusBadge tone={s.tone} className="text-xs">
            {s.label}
          </StatusBadge>
          <span>创建于 {formatDateTime(t.created_at)}</span>
        </SheetDescription>
      </SheetHeader>
      <div ref={scrollRef} className="min-h-0 flex-1 overflow-y-auto p-4">
        {detail.error && !detail.data ? (
          <LoadError message={detail.error.message} onRetry={detail.reload} />
        ) : !messages ? (
          <div className="flex flex-col gap-3">
            <Skeleton className="h-16 w-3/4 self-end" />
            <Skeleton className="h-20 w-3/4" />
          </div>
        ) : (
          <ol className="flex flex-col gap-4" aria-label="对话记录">
            {messages.map((m) => (
              <Bubble key={m.id} m={m} />
            ))}
          </ol>
        )}
      </div>
      {t.status === "closed" ? (
        <div className="border-t p-4">
          <Notice title="工单已关闭">如果问题还没解决，请新建一个工单。</Notice>
        </div>
      ) : (
        <ReplyForm
          ticketId={t.id}
          api={api}
          onSent={() => {
            detail.reload()
            onChanged()
          }}
        />
      )}
    </>
  )
}

function ReplyForm({ ticketId, api, onSent }: { ticketId: string; api: PortalApi; onSent: () => void }) {
  const [text, setText] = React.useState("")
  const [error, setError] = React.useState<string | null>(null)
  const [sending, setSending] = React.useState(false)
  const picked = usePickedImages()
  const ref = React.useRef<HTMLTextAreaElement>(null)

  async function submit(e: React.FormEvent) {
    e.preventDefault()
    if (!text.trim() && !picked.files.length) {
      setError("写点内容，或者添加图片")
      ref.current?.focus()
      return
    }
    setSending(true)
    try {
      const { links, failed } = picked.files.length ? await uploadImages(api, ticketId, picked.files) : { links: [], failed: [] }
      if (failed.length && !links.length && !text.trim()) throw new Error(`图片上传失败：${failed.join("；")}`)
      const content = [text.trim(), links.join("\n")].filter(Boolean).join("\n\n")
      await api.reply(ticketId, content)
      setText("")
      picked.clear()
      if (failed.length) toast.warning(`已发送，但有图片没传上去：${failed.join("；")}`)
      onSent()
    } catch (err) {
      toast.error(errorText(err, "发送失败，请重试"))
    } finally {
      setSending(false)
    }
  }

  return (
    <form onSubmit={submit} noValidate className="flex flex-col gap-2 border-t p-3" aria-label="回复工单">
      <Field data-invalid={!!error || undefined}>
        <FieldLabel htmlFor="ticket-reply" className="sr-only">
          回复内容
        </FieldLabel>
        <Textarea
          ref={ref}
          id="ticket-reply"
          rows={3}
          className="max-h-48 min-h-20"
          placeholder="补充信息或回复客服…"
          value={text}
          aria-invalid={!!error || undefined}
          aria-describedby={error ? "ticket-reply-error" : undefined}
          onChange={(e) => {
            setText(e.target.value)
            if (error) setError(null)
          }}
          onKeyDown={(e) => {
            if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) e.currentTarget.form?.requestSubmit()
          }}
        />
        {error ? <FieldError id="ticket-reply-error">{error}</FieldError> : null}
      </Field>
      <Attachments
        picked={picked}
        disabled={sending}
        trailing={
          <Button type="submit" className={TOUCH} disabled={sending}>
            {sending ? <Spinner data-icon="inline-start" /> : <SendIcon data-icon="inline-start" />}
            发送
          </Button>
        }
      />
    </form>
  )
}
