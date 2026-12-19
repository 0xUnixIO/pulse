import * as React from "react"
import { CircleAlertIcon, InfoIcon, TriangleAlertIcon } from "lucide-react"

import { cn } from "@/lib/utils"

const STYLE = {
  info: { box: "bg-muted/50", icon: "text-muted-foreground", Icon: InfoIcon },
  warning: { box: "border-warning/40 bg-warning/10", icon: "text-warning", Icon: TriangleAlertIcon },
  destructive: { box: "border-destructive/30 bg-destructive/5", icon: "text-destructive", Icon: CircleAlertIcon },
} as const

/** 表单里的一段提示（项目里还没有 Alert 组件）：图标 + 文字，可带一个操作按钮。 */
export function Callout({
  tone = "info",
  children,
  action,
  className,
}: {
  tone?: keyof typeof STYLE
  children: React.ReactNode
  action?: React.ReactNode
  className?: string
}) {
  const s = STYLE[tone]
  return (
    <div className={cn("flex flex-wrap items-start gap-x-2 gap-y-2 rounded-lg border px-3 py-2.5 text-sm", s.box, className)}>
      <s.Icon aria-hidden className={cn("mt-0.5 size-4 shrink-0", s.icon)} />
      <div className="min-w-0 flex-1 leading-relaxed">{children}</div>
      {action ? <div className="ml-6 shrink-0 sm:ml-0">{action}</div> : null}
    </div>
  )
}
