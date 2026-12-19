import * as React from "react"
import { ActivityIcon, CircleAlertIcon, InfoIcon, TriangleAlertIcon } from "lucide-react"

import { Page } from "@/components/page"
import { ThemeToggle } from "@/components/theme-toggle"
import { cn } from "@/lib/utils"

/** 自助页、商店这类给普通用户看的页面：顶栏（品牌、右侧操作、主题）+ 居中的窄内容区。 */
export function PublicShell({
  actions,
  children,
  className,
}: {
  actions?: React.ReactNode
  children: React.ReactNode
  className?: string
}) {
  return (
    <div className="flex min-h-svh flex-col bg-muted/40">
      <header className="sticky top-0 z-20 border-b bg-background/95 backdrop-blur supports-backdrop-filter:bg-background/80">
        <div className="mx-auto flex h-14 w-full max-w-3xl items-center gap-2 px-4">
          <div className="flex items-center gap-2 font-semibold">
            <div className="flex size-7 items-center justify-center rounded-md bg-primary text-primary-foreground">
              <ActivityIcon className="size-4" aria-hidden />
            </div>
            Pulse
          </div>
          <div className="ml-auto flex items-center gap-1">
            {actions}
            <ThemeToggle />
          </div>
        </div>
      </header>
      <main className="flex-1">
        <Page className={cn("mx-auto w-full max-w-3xl", className)}>{children}</Page>
      </main>
    </div>
  )
}

const NOTICE_STYLE = {
  info: { box: "border-border bg-card", icon: InfoIcon, iconClass: "text-muted-foreground" },
  warning: { box: "border-warning/40 bg-warning/10", icon: TriangleAlertIcon, iconClass: "text-warning" },
  destructive: { box: "border-destructive/30 bg-destructive/5", icon: CircleAlertIcon, iconClass: "text-destructive" },
} as const

/** 页面里的提示条：图标 + 标题 + 说明 + 可选的操作按钮。 */
export function Notice({
  tone = "info",
  title,
  children,
  actions,
  className,
  role = "status",
}: {
  tone?: keyof typeof NOTICE_STYLE
  title?: React.ReactNode
  children?: React.ReactNode
  actions?: React.ReactNode
  className?: string
  role?: "status" | "alert"
}) {
  const s = NOTICE_STYLE[tone]
  const Icon = s.icon
  return (
    <div role={role} className={cn("flex gap-3 rounded-xl border p-3 text-sm", s.box, className)}>
      <Icon className={cn("mt-0.5 size-4 shrink-0", s.iconClass)} aria-hidden />
      <div className="flex min-w-0 flex-1 flex-col gap-2">
        <div className="flex flex-col gap-0.5">
          {title ? <p className="font-medium text-pretty">{title}</p> : null}
          {children ? <div className="text-pretty text-muted-foreground">{children}</div> : null}
        </div>
        {actions ? <div className="flex flex-wrap gap-2">{actions}</div> : null}
      </div>
    </div>
  )
}

/** 触屏上把按钮做高一些（至少 40px），鼠标下保持紧凑。 */
export const TOUCH = "pointer-coarse:h-10"
