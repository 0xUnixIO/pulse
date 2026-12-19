import * as React from "react"
import { CheckIcon, CopyIcon } from "lucide-react"
import { toast } from "sonner"

import { Button } from "@/components/ui/button"
import { copyText } from "@/lib/clipboard"

/** 复制按钮：复制成功后图标变成对勾 2 秒，并读出"已复制"。 */
export function CopyButton({
  value,
  label = "复制",
  children,
  variant = "ghost",
  size,
  className,
}: {
  value: string
  /** 无障碍名称，图标按钮必须给出说清复制什么，如"复制订阅链接"。 */
  label?: string
  children?: React.ReactNode
  variant?: React.ComponentProps<typeof Button>["variant"]
  size?: React.ComponentProps<typeof Button>["size"]
  className?: string
}) {
  const [copied, setCopied] = React.useState(false)
  const ref = React.useRef<HTMLButtonElement>(null)

  async function onClick() {
    try {
      // 在弹窗里时把临时输入框放进弹窗，避开焦点锁定
      await copyText(value, ref.current?.closest<HTMLElement>("[role=dialog]"))
      setCopied(true)
      toast.success("已复制")
      setTimeout(() => setCopied(false), 2000)
    } catch {
      toast.error("复制失败，请手动选择复制")
    }
  }

  const Icon = copied ? CheckIcon : CopyIcon
  return (
    <Button
      ref={ref}
      type="button"
      variant={variant}
      size={size ?? (children ? "sm" : "icon-sm")}
      className={className}
      onClick={onClick}
      aria-label={children ? undefined : label}
      title={children ? undefined : label}
    >
      <Icon data-icon={children ? "inline-start" : undefined} />
      {children}
    </Button>
  )
}
