import { Progress } from "@/components/ui/progress"
import { cn } from "@/lib/utils"

import { usageTone } from "./shared"

/** 流量用量条：80% 起变提醒色，用满变红。不限额度时不画。 */
export function UsageBar({ used, limit, className }: { used: number; limit: number; className?: string }) {
  if (limit <= 0) return null
  const tone = usageTone(used, limit)
  const pct = Math.min(100, Math.round((used / limit) * 100))
  return (
    <Progress
      value={pct}
      aria-label={`已用 ${pct}%`}
      className={cn(
        tone === "warning" && "[&_[data-slot=progress-indicator]]:bg-warning",
        tone === "destructive" && "[&_[data-slot=progress-indicator]]:bg-destructive",
        className
      )}
    />
  )
}
