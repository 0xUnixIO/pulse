import * as React from "react"
import { CircleAlertIcon, InfoIcon, TriangleAlertIcon } from "lucide-react"

import { cn } from "@/lib/utils"

const STYLE = {
  info: { box: "border-border bg-muted/40", icon: InfoIcon, iconClass: "text-muted-foreground" },
  warning: { box: "border-warning/40 bg-warning/10", icon: TriangleAlertIcon, iconClass: "text-warning" },
  destructive: { box: "border-destructive/40 bg-destructive/10", icon: CircleAlertIcon, iconClass: "text-destructive" },
} as const

/** 页内提示条（项目里还没有 shadcn 的 Alert，这里先用语义色拼一个，只给节点页用）。 */
export function Notice({
  tone = "info",
  title,
  children,
  action,
  className,
}: {
  tone?: keyof typeof STYLE
  title: React.ReactNode
  children?: React.ReactNode
  action?: React.ReactNode
  className?: string
}) {
  const s = STYLE[tone]
  const Icon = s.icon
  return (
    <div role={tone === "destructive" ? "alert" : "status"} className={cn("flex flex-wrap items-start gap-x-3 gap-y-2 rounded-lg border px-3 py-2.5 text-sm", s.box, className)}>
      <Icon className={cn("mt-0.5 size-4 shrink-0", s.iconClass)} aria-hidden />
      <div className="min-w-0 flex-1 space-y-1">
        <p className="font-medium">{title}</p>
        {children ? <div className="text-muted-foreground">{children}</div> : null}
      </div>
      {action ? <div className="flex shrink-0 gap-2">{action}</div> : null}
    </div>
  )
}
