import * as React from "react"

import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { Textarea } from "@/components/ui/textarea"
import { renderMarkdown } from "@/lib/markdown"
import { cn } from "@/lib/utils"

/**
 * 渲染工单、公告的 Markdown。HTML 已由 renderMarkdown 用 DOMPurify 清洗。
 * 点图片在新标签页打开原图（图片本身在 Markdown 里没有链接）。
 */
export function Markdown({ source, className }: { source: string; className?: string }) {
  const html = React.useMemo(() => renderMarkdown(source), [source])
  return (
    <div
      className={cn(
        "prose prose-sm max-w-none prose-neutral dark:prose-invert wrap-break-word",
        "[&_img]:my-2 [&_img]:max-h-72 [&_img]:cursor-zoom-in [&_img]:rounded-md [&_img]:border",
        "[&>:first-child]:mt-0 [&>:last-child]:mb-0",
        className
      )}
      onClick={(e) => {
        const t = e.target
        if (t instanceof HTMLImageElement && t.src) window.open(t.src, "_blank", "noopener,noreferrer")
      }}
      dangerouslySetInnerHTML={{ __html: html }}
    />
  )
}

/**
 * Markdown 输入框：「编写 / 预览」两个标签，外框跟普通输入框一样有焦点和出错样式。
 * `actions` 放在标签栏右侧（如插入图片），`footer` 放在输入区下方（如提示和发送按钮）。
 */
export function MarkdownEditor({
  id,
  value,
  onChange,
  textareaRef,
  placeholder,
  invalid,
  describedBy,
  className,
  textareaClassName,
  actions,
  footer,
  ...textareaProps
}: {
  id: string
  value: string
  onChange: (v: string) => void
  textareaRef?: React.Ref<HTMLTextAreaElement>
  placeholder?: string
  invalid?: boolean
  describedBy?: string
  className?: string
  textareaClassName?: string
  actions?: React.ReactNode
  footer?: React.ReactNode
} & Pick<React.ComponentProps<"textarea">, "onKeyDown" | "onPaste" | "required" | "name" | "disabled" | "aria-label">) {
  const [tab, setTab] = React.useState<"write" | "preview">("write")
  return (
    <Tabs
      value={tab}
      onValueChange={(v) => setTab(v as "write" | "preview")}
      className={cn(
        "gap-0 overflow-hidden rounded-lg border border-input transition-colors dark:bg-input/30",
        "has-[textarea:focus-visible]:border-ring has-[textarea:focus-visible]:ring-3 has-[textarea:focus-visible]:ring-ring/50",
        invalid && "border-destructive ring-3 ring-destructive/20 dark:ring-destructive/40",
        className
      )}
    >
      <div className="flex items-center gap-1 border-b px-1.5">
        <TabsList variant="line" className="h-9">
          <TabsTrigger value="write" className="flex-none px-2">
            编写
          </TabsTrigger>
          <TabsTrigger value="preview" className="flex-none px-2">
            预览
          </TabsTrigger>
        </TabsList>
        {actions ? <div className="ml-auto flex items-center gap-1">{actions}</div> : null}
      </div>
      <TabsContent value="write">
        <Textarea
          ref={textareaRef}
          id={id}
          value={value}
          placeholder={placeholder}
          aria-invalid={invalid || undefined}
          aria-describedby={describedBy}
          onChange={(e) => onChange(e.target.value)}
          className={cn(
            "rounded-none border-0 bg-transparent shadow-none focus-visible:ring-0 aria-invalid:ring-0 dark:bg-transparent",
            textareaClassName
          )}
          {...textareaProps}
        />
      </TabsContent>
      <TabsContent value="preview" className={cn("overflow-y-auto px-2.5 py-2", textareaClassName)}>
        {value.trim() ? <Markdown source={value} /> : <p className="text-sm text-muted-foreground">没有可预览的内容</p>}
      </TabsContent>
      {footer ? <div className="flex flex-wrap items-center gap-2 border-t px-2 py-1.5">{footer}</div> : null}
    </Tabs>
  )
}
