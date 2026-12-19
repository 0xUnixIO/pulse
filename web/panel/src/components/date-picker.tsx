import * as React from "react"
import { addMonths, addYears, endOfDay, format, isValid, parseISO, set, startOfDay } from "date-fns"
import { CalendarIcon, XIcon } from "lucide-react"
import { zhCN } from "react-day-picker/locale"

import { Button } from "@/components/ui/button"
import { Calendar } from "@/components/ui/calendar"
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover"
import { cn } from "@/lib/utils"

export type DatePreset = { label: string; get: (from: Date) => Date }

/** 到期日常用的快捷项：从"原到期日和今天里较晚的那个"往后加。 */
export const EXPIRY_PRESETS: DatePreset[] = [
  { label: "+1 个月", get: (d) => addMonths(d, 1) },
  { label: "+3 个月", get: (d) => addMonths(d, 3) },
  { label: "+6 个月", get: (d) => addMonths(d, 6) },
  { label: "+1 年", get: (d) => addYears(d, 1) },
]

function toDate(v: string | null | undefined): Date | undefined {
  if (!v) return undefined
  const d = parseISO(v)
  return isValid(d) ? d : undefined
}

/**
 * 日期选择：值是 ISO 字符串，null 表示不设（如永久有效）。
 * 只选日期：改日期时保留原来的时刻；原来没有值时按 dayEdge 取当天的开头或结尾（本地时区）。
 * 到期日用结尾（默认）："到期日 15 号"表示 15 号整天都能用；记录某件事发生的日子用开头。
 * presets 从原日期和今天里较晚的那个往后算，续期时不会把已过期的日期再往前算。
 */
export function DatePicker({
  id,
  value,
  onChange,
  placeholder = "选择日期",
  emptyLabel,
  presets,
  clearable = true,
  invalid,
  dayEdge = "end",
  className,
}: {
  id?: string
  value: string | null | undefined
  onChange: (v: string | null) => void
  placeholder?: string
  /** 值为空时按钮上显示的字，如"永久有效"。 */
  emptyLabel?: string
  presets?: DatePreset[]
  clearable?: boolean
  invalid?: boolean
  /** 原来没有值时取当天的哪一刻：end = 23:59:59（到期类），start = 00:00（发生日期类）。 */
  dayEdge?: "start" | "end"
  className?: string
}) {
  const [open, setOpen] = React.useState(false)
  const date = toDate(value)
  const base = (() => {
    const today = startOfDay(new Date())
    return date && date > today ? date : today
  })()

  function pick(d: Date | undefined) {
    if (!d) onChange(null)
    else if (date) onChange(set(d, { hours: date.getHours(), minutes: date.getMinutes(), seconds: date.getSeconds(), milliseconds: 0 }).toISOString())
    else onChange((dayEdge === "start" ? startOfDay(d) : set(endOfDay(d), { milliseconds: 0 })).toISOString())
    setOpen(false)
  }

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <div className={cn("flex items-center gap-1", className)}>
        <PopoverTrigger
          render={
            <Button
              id={id}
              type="button"
              variant="outline"
              aria-invalid={invalid || undefined}
              className={cn("flex-1 justify-start font-normal", !date && "text-muted-foreground")}
            />
          }
        >
          <CalendarIcon data-icon="inline-start" />
          {date ? format(date, "yyyy-MM-dd") : (emptyLabel ?? placeholder)}
        </PopoverTrigger>
        {clearable && date ? (
          <Button type="button" variant="ghost" size="icon" aria-label={emptyLabel ? `改为${emptyLabel}` : "清除日期"} onClick={() => onChange(null)}>
            <XIcon />
          </Button>
        ) : null}
      </div>
      <PopoverContent className="w-auto p-0" align="start">
        {presets?.length ? (
          <div className="flex flex-wrap gap-1 border-b p-2">
            {presets.map((p) => (
              <Button key={p.label} type="button" variant="secondary" size="xs" onClick={() => pick(p.get(base))}>
                {p.label}
              </Button>
            ))}
          </div>
        ) : null}
        <Calendar
          mode="single"
          locale={zhCN}
          selected={date}
          defaultMonth={date ?? base}
          onSelect={pick}
          captionLayout="dropdown"
          startMonth={addYears(new Date(), -3)}
          endMonth={addYears(new Date(), 5)}
        />
      </PopoverContent>
    </Popover>
  )
}

