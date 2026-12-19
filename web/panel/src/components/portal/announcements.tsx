import * as React from "react"
import { HistoryIcon, MegaphoneIcon } from "lucide-react"

import { Button } from "@/components/ui/button"
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog"
import { formatDate } from "@/lib/format"
import { renderMarkdown } from "@/lib/markdown"

import type { Announcement } from "./api"
import { TOUCH } from "./public-shell"

function Markdown({ source }: { source: string }) {
  // 内容已经过 DOMPurify 清洗（见 @/lib/markdown）
  const html = React.useMemo(() => renderMarkdown(source), [source])
  return <div className="prose prose-sm max-w-none text-pretty dark:prose-invert" dangerouslySetInnerHTML={{ __html: html }} />
}

/** 当前公告直接展示；以前的公告收在“历史公告”里。 */
export function Announcements({ items }: { items: Announcement[] }) {
  const [open, setOpen] = React.useState(false)
  const active = items.find((a) => a.enabled)
  const history = items.filter((a) => !a.enabled)
  if (!active && history.length === 0) return null

  const historyButton = history.length ? (
    <Button variant="ghost" size="sm" className={TOUCH} onClick={() => setOpen(true)}>
      <HistoryIcon data-icon="inline-start" />
      历史公告（{history.length}）
    </Button>
  ) : null

  return (
    <>
      {active ? (
        <Card size="sm">
          <CardHeader>
            <CardTitle className="flex items-center gap-2">
              <MegaphoneIcon className="size-4 shrink-0 text-muted-foreground" aria-hidden />
              {active.title || "公告"}
            </CardTitle>
            <CardDescription>{formatDate(active.created_at)}</CardDescription>
          </CardHeader>
          {active.content ? (
            <CardContent>
              <Markdown source={active.content} />
            </CardContent>
          ) : null}
          {historyButton ? <CardContent className="-mb-1 flex justify-end">{historyButton}</CardContent> : null}
        </Card>
      ) : (
        <div className="flex justify-end">{historyButton}</div>
      )}

      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent className="flex max-h-[85svh] flex-col gap-0 overflow-hidden p-0 sm:max-w-lg">
          <DialogHeader className="border-b p-4">
            <DialogTitle>历史公告</DialogTitle>
            <DialogDescription>以前发过的通知，可能已经过时。</DialogDescription>
          </DialogHeader>
          <div className="flex min-h-0 flex-1 flex-col divide-y overflow-y-auto">
            {history.map((a) => (
              <article key={a.id} className="flex flex-col gap-2 p-4">
                <header>
                  <h3 className="font-medium">{a.title || "公告"}</h3>
                  <p className="text-xs text-muted-foreground">{formatDate(a.created_at)}</p>
                </header>
                {a.content ? <Markdown source={a.content} /> : null}
              </article>
            ))}
          </div>
        </DialogContent>
      </Dialog>
    </>
  )
}
