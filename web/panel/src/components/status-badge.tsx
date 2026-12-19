import * as React from "react"

import { cn } from "@/lib/utils"

export type Tone = "success" | "warning" | "destructive" | "muted" | "info"

const DOT: Record<Tone, string> = {
  success: "bg-success",
  warning: "bg-warning",
  destructive: "bg-destructive",
  muted: "bg-muted-foreground/50",
  info: "bg-primary",
}

/**
 * 状态标签：圆点 + 文字。颜色只是辅助，文字本身要能说清状态
 * （色弱用户和打印时也能看懂）。
 */
export function StatusBadge({
  tone,
  children,
  className,
  ...props
}: { tone: Tone; children: React.ReactNode } & React.ComponentProps<"span">) {
  return (
    <span
      data-tone={tone}
      className={cn(
        "inline-flex items-center gap-1.5 text-sm whitespace-nowrap",
        tone === "muted" ? "text-muted-foreground" : "text-foreground",
        className
      )}
      {...props}
    >
      <span aria-hidden className={cn("size-1.5 shrink-0 rounded-full", DOT[tone])} />
      {children}
    </span>
  )
}
