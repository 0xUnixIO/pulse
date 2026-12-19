import * as React from "react"
import { Link } from "@tanstack/react-router"
import { ChevronRightIcon, CircleCheckIcon, RotateCwIcon } from "lucide-react"

import { CopyButton } from "@/components/copy-button"
import type { EnrollToken } from "@/components/nodes/node-api"
import { Button } from "@/components/ui/button"
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible"
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import { formatDateTime } from "@/lib/format"
import type { Node } from "@/lib/types"

/**
 * 安装命令：每次打开都签一个新的一次性令牌（1 小时有效）。
 * 新机器装好后节点会连上面板，这里每 3 秒看一次，连上了就告诉用户。
 * 已经在线的节点重新运行这条命令等于重装/手动更新。
 */
export function InstallDialog({
  node,
  onOpenChange,
  showDetailLink = false,
}: {
  node: Node | null
  onOpenChange: (open: boolean) => void
  /** 新建后弹出时给一个"查看节点"的入口。 */
  showDetailLink?: boolean
}) {
  return (
    <Dialog open={!!node} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-2xl">
        {node ? <InstallBody key={node.id} node={node} showDetailLink={showDetailLink} onClose={() => onOpenChange(false)} /> : null}
      </DialogContent>
    </Dialog>
  )
}

function InstallBody({ node, showDetailLink, onClose }: { node: Node; showDetailLink: boolean; onClose: () => void }) {
  const onAuthError = useAuthErrorHandler()
  const [enroll, setEnroll] = React.useState<EnrollToken | null>(null)
  const [error, setError] = React.useState<string | null>(null)
  const [wasOnline] = React.useState(!!node.online)
  const [online, setOnline] = React.useState(!!node.online)

  const issue = React.useCallback(async () => {
    setEnroll(null)
    setError(null)
    try {
      setEnroll(await api.post<EnrollToken>(`/nodes/${node.id}/enroll-token`, {}))
    } catch (e) {
      if (!onAuthError(e)) setError(e instanceof Error ? e.message : "生成安装命令失败")
    }
  }, [node.id, onAuthError])

  React.useEffect(() => {
    issue()
  }, [issue])

  // 等新节点连上来
  React.useEffect(() => {
    if (wasOnline || online) return
    const t = setInterval(() => {
      api
        .get<Node>(`/nodes/${node.id}`)
        .then((n) => n.online && setOnline(true))
        .catch(() => {})
    }, 3000)
    return () => clearInterval(t)
  }, [node.id, wasOnline, online])

  return (
    <>
      <DialogHeader>
        <DialogTitle>安装「{node.name}」的节点程序</DialogTitle>
        <DialogDescription>
          在这台机器上用 root 运行下面的命令。命令里的令牌只能用一次
          {enroll ? `，${formatDateTime(enroll.expires_at)} 前有效` : ""}。
        </DialogDescription>
      </DialogHeader>

      <div className="flex min-w-0 flex-col gap-3">
        {error ? (
          <div role="alert" className="flex flex-wrap items-center gap-3 rounded-lg border border-destructive/30 p-3 text-sm text-destructive">
            <span className="min-w-0 flex-1">{error}</span>
            <Button variant="outline" size="sm" onClick={issue}>
              <RotateCwIcon data-icon="inline-start" />
              重试
            </Button>
          </div>
        ) : !enroll ? (
          <Skeleton className="h-20 w-full" />
        ) : (
          <>
            <CommandBlock label="安装命令" command={enroll.install_command} />
            <p className="text-sm text-muted-foreground">
              节点会连到 <span className="font-mono text-foreground">{enroll.server_url || "（未知地址）"}</span> 注册；地址不对时，换成节点能访问的面板网址打开本页再生成。
            </p>
            <Collapsible>
              <CollapsibleTrigger render={<Button variant="ghost" size="sm" className="-ml-2.5 data-[panel-open]:[&_svg]:rotate-90" />}>
                <ChevronRightIcon data-icon="inline-start" className="transition-transform" />
                机器上已经装了 pulse-node，只重新注册
              </CollapsibleTrigger>
              <CollapsibleContent className="pt-2">
                <CommandBlock label="注册命令" command={enroll.manual_command} />
              </CollapsibleContent>
            </Collapsible>
          </>
        )}
      </div>

      <DialogFooter className="items-center sm:justify-between">
        <p className="flex items-center gap-2 text-sm" role="status">
          {wasOnline ? (
            <span className="text-muted-foreground">节点现在在线；在机器上重新运行会重装节点程序并重启它。</span>
          ) : online ? (
            <>
              <CircleCheckIcon className="size-4 text-success" aria-hidden />
              节点已连上面板
            </>
          ) : (
            <>
              <Spinner className="text-muted-foreground" aria-hidden />
              <span className="text-muted-foreground">等待节点连上面板…</span>
            </>
          )}
        </p>
        <div className="flex gap-2">
          {showDetailLink && online && !wasOnline ? (
            <Button variant="outline" nativeButton={false} render={<Link to="/panel/nodes/$nodeId" params={{ nodeId: node.id }} />} onClick={onClose}>
              查看节点
            </Button>
          ) : null}
          <Button onClick={onClose}>完成</Button>
        </div>
      </DialogFooter>
    </>
  )
}

function CommandBlock({ label, command }: { label: string; command: string }) {
  return (
    <div className="relative min-w-0 rounded-lg border bg-muted/50">
      <pre aria-label={label} className="overflow-x-auto p-3 pr-12 font-mono text-xs leading-relaxed break-all whitespace-pre-wrap">
        {command}
      </pre>
      <CopyButton value={command} label={`复制${label}`} className="absolute top-1.5 right-1.5" />
    </div>
  )
}
