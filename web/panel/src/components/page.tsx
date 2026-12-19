import * as React from "react"

import { cn } from "@/lib/utils"

/** 页面主体：统一内边距和区块间距。 */
export function Page({ className, ...props }: React.ComponentProps<"div">) {
  return <div className={cn("flex flex-1 flex-col gap-4 p-4 md:gap-6 md:p-6", className)} {...props} />
}

/** 页面标题行：左边标题和一句说明，右边放这一页的主要操作。 */
export function PageHeader({
  title,
  description,
  actions,
  className,
}: {
  title: React.ReactNode
  description?: React.ReactNode
  actions?: React.ReactNode
  className?: string
}) {
  return (
    <div className={cn("flex flex-wrap items-end justify-between gap-x-4 gap-y-3", className)}>
      <div className="min-w-0 space-y-1">
        <h1 className="font-heading text-xl font-semibold tracking-tight md:text-2xl">{title}</h1>
        {description ? <p className="text-sm text-muted-foreground">{description}</p> : null}
      </div>
      {actions ? <div className="flex flex-wrap items-center gap-2">{actions}</div> : null}
    </div>
  )
}

/** 表格上方的筛选栏：搜索框、筛选、计数。用 <search> 标出这是筛选区域。 */
export function Toolbar({ className, children }: { className?: string; children: React.ReactNode }) {
  return (
    <search className={cn("flex flex-wrap items-center gap-2", className)} aria-label="筛选">
      {children}
    </search>
  )
}

/** 表格外框：圆角边框，窄屏时横向滚动。 */
export function TableFrame({ className, ...props }: React.ComponentProps<"div">) {
  return <div className={cn("overflow-hidden rounded-xl border bg-card", className)} {...props} />
}
