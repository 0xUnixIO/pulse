import { RotateCwIcon, TriangleAlertIcon } from "lucide-react"

import { Button } from "@/components/ui/button"
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty"

/** 列表加载失败：说清楚原因，给一个重试。不要把失败显示成"没有数据"。 */
export function LoadError({ message, onRetry, title = "加载失败" }: { message: string; onRetry: () => void; title?: string }) {
  return (
    <Empty className="border" role="alert">
      <EmptyHeader>
        <EmptyMedia variant="icon">
          <TriangleAlertIcon />
        </EmptyMedia>
        <EmptyTitle>{title}</EmptyTitle>
        <EmptyDescription>{message}</EmptyDescription>
      </EmptyHeader>
      <EmptyContent>
        <Button variant="outline" onClick={onRetry}>
          <RotateCwIcon data-icon="inline-start" />
          重试
        </Button>
      </EmptyContent>
    </Empty>
  )
}
