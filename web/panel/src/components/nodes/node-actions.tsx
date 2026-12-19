import * as React from "react"
import { useNavigate } from "@tanstack/react-router"
import {
  CircleArrowUpIcon,
  MoreHorizontalIcon,
  PencilIcon,
  PowerIcon,
  PowerOffIcon,
  RefreshCwIcon,
  TerminalIcon,
  Trash2Icon,
} from "lucide-react"
import { toast } from "sonner"

import { useConfirm } from "@/components/confirm"
import { compareVersions, fetchLatestRelease, type RuntimeInfo } from "@/components/nodes/node-api"
import { Button } from "@/components/ui/button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import type { Line } from "@/lib/lines"
import type { Node } from "@/lib/types"

const msg = (e: unknown, fallback: string) => (e instanceof Error ? e.message : fallback)

/** 节点上的运行操作，列表和详情页共用。onChanged 在节点数据可能变了之后调用。 */
export function useNodeActions(onChanged: () => unknown) {
  const onAuthError = useAuthErrorHandler()
  const confirm = useConfirm()
  const navigate = useNavigate()

  const fail = React.useCallback(
    (e: unknown, fallback: string) => {
      if (!onAuthError(e)) toast.error(msg(e, fallback))
    },
    [onAuthError]
  )

  /** 让节点立即重新拉一遍配置（不重启进程）。 */
  async function reapply(n: Node) {
    try {
      await api.post(`/nodes/${n.id}/runtime/restart`, {})
      toast.success(`已向「${n.name}」重新下发配置`)
      onChanged()
    } catch (e) {
      fail(e, "下发失败")
    }
  }

  async function reapplyAll() {
    try {
      const r = await api.post<{ nodes: number }>("/system/nodes/apply", {})
      if (r.nodes) toast.success(`已向 ${r.nodes} 个在线节点重新下发配置`)
      else toast.info("没有在线节点，没有可下发的")
    } catch (e) {
      fail(e, "下发失败")
    }
  }

  /** 更新节点程序：先比版本，只有同一系列里的新版本才直接确认；跨系列（如旧 Go 版）要明确警告。 */
  async function update(n: Node, knownVersion?: string) {
    let local = knownVersion
    let latest: string
    try {
      const [rt, l] = await Promise.all([
        local ? Promise.resolve(null) : api.get<RuntimeInfo>(`/nodes/${n.id}/runtime`),
        fetchLatestRelease(true),
      ])
      local = local ?? rt?.node_version
      latest = l
    } catch (e) {
      fail(e, "检查新版本失败")
      return
    }

    const run = () => {
      toast.promise(api.post<{ ok: boolean; version: string; message?: string }>(`/nodes/${n.id}/update`, {}), {
        loading: `「${n.name}」正在下载并试运行 ${latest}，可能要几分钟…`,
        success: (r) => (r.message ? `「${n.name}」${r.message}` : `「${n.name}」已更新到 ${r.version}，正在重启`),
        error: (e) => {
          onAuthError(e)
          return `「${n.name}」更新失败：${msg(e, "未知错误")}`
        },
      })
    }

    switch (compareVersions(local, latest)) {
      case "same":
        toast.info(`「${n.name}」已是最新版本 ${local}`)
        return
      case "older":
        toast.info("没有可用的更新", { description: `GitHub 最新发布是 ${latest}，「${n.name}」已经是 ${local}。` })
        return
      case "other-line":
        confirm({
          title: `最新发布 ${latest} 可能不是这一代节点程序`,
          description: `「${n.name}」现在是 ${local}，GitHub 上的最新发布是 ${latest}，跨了大版本。目前最新发布仍是旧版（Go）节点程序，装上后可能连不上现在的面板，一般不要更新。`,
          confirmText: "仍然更新",
          destructive: true,
          onConfirm: run,
        })
        return
      default:
        confirm({
          title: `把「${n.name}」更新到 ${latest}？`,
          description: `现在是 ${local ?? "未知版本"}。节点会自己下载、校验并试运行新版本，成功后重启，连接会中断几秒。`,
          confirmText: "更新程序",
          onConfirm: run,
        })
    }
  }

  function setDisabled(n: Node, disabled: boolean) {
    const save = async () => {
      await api.put(`/nodes/${n.id}`, { disabled })
      toast.success(disabled ? `已停用「${n.name}」` : `已启用「${n.name}」`)
      await onChanged()
    }
    if (!disabled) {
      save().catch((e) => fail(e, "启用失败"))
      return
    }
    confirm({
      title: `停用「${n.name}」？`,
      description: "停用后用户订阅里不再出现它的线路，从其他节点中转到它的线路会失效，面板也不再给它下发配置（机器上已经生效的配置不会被撤掉）。随时可以重新启用。",
      confirmText: "停用节点",
      onConfirm: save,
    })
  }

  /** 删除前先查有没有别的节点中转到它（后端会拒绝），有就引导去改入站。 */
  function remove(n: Node, lines: Line[] | null, after: () => unknown) {
    const relays = lines?.filter((l) => l.inbound.relay_to === n.id && l.inbound.node_id !== n.id) ?? []
    if (relays.length) {
      const names = relays.map((l) => `${l.node?.name ?? "?"} 的「${l.label}」`).join("、")
      confirm({
        title: `还不能删除「${n.name}」`,
        description: `${names} 中转到这台节点。先在入站里改掉这些中转，再删除它。`,
        confirmText: "去改入站",
        onConfirm: () => navigate({ to: "/panel/inbounds" }),
      })
      return
    }
    const own = lines?.filter((l) => l.inbound.node_id === n.id).length
    confirm({
      title: `删除节点「${n.name}」？`,
      description: [
        own === undefined
          ? "这台节点上的线路（入站、接入地址和用户授权）会一起删除，用户订阅里不再有它们。"
          : own > 0
            ? `这台节点上的 ${own} 条线路（入站、接入地址和用户授权）会一起删除，用户订阅里不再有它们。`
            : "这台节点上没有线路。",
        "指向它的域名会变成未分配；历史流量记录保留。机器上的节点程序不会被卸载，但再也连不上面板。",
      ].join(""),
      confirmText: "删除节点",
      destructive: true,
      onConfirm: async () => {
        await api.del(`/nodes/${n.id}`)
        toast.success(`已删除「${n.name}」`)
        await after()
      },
    })
  }

  return { reapply, reapplyAll, update, setDisabled, remove }
}

export type NodeActions = ReturnType<typeof useNodeActions>

/**
 * 行尾"⋯"菜单。常用在前，停用/删除放最后。
 * 运行类操作（下发、更新）要节点在线；离线时置灰。停用的节点不下发配置。
 */
export function NodeMenu({
  node,
  version,
  actions,
  lines,
  onEdit,
  onInstall,
  onDeleted,
  showEdit = true,
  showReapply = true,
  trigger,
}: {
  node: Node
  /** 已知的节点程序版本，省一次请求。 */
  version?: string
  actions: NodeActions
  lines: Line[] | null
  onEdit: () => void
  onInstall: () => void
  onDeleted: () => unknown
  showEdit?: boolean
  showReapply?: boolean
  trigger?: React.ReactElement
}) {
  // 停用的节点面板不给它下发配置，但还连着时可以更新程序
  const canApply = !!node.online && !node.disabled
  return (
    <DropdownMenu>
      <DropdownMenuTrigger render={trigger ?? <Button variant="ghost" size="icon-sm" aria-label={`${node.name} 的更多操作`} />}>
        <MoreHorizontalIcon />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-48">
        {showEdit ? (
          <DropdownMenuItem onClick={onEdit}>
            <PencilIcon />
            编辑
          </DropdownMenuItem>
        ) : null}
        <DropdownMenuItem onClick={onInstall}>
          <TerminalIcon />
          安装命令
        </DropdownMenuItem>
        {showReapply ? (
          <DropdownMenuItem disabled={!canApply} onClick={() => actions.reapply(node)}>
            <RefreshCwIcon />
            重新下发配置
          </DropdownMenuItem>
        ) : null}
        <DropdownMenuItem disabled={!node.online} onClick={() => actions.update(node, version)}>
          <CircleArrowUpIcon />
          更新节点程序
        </DropdownMenuItem>
        <DropdownMenuSeparator />
        {node.disabled ? (
          <DropdownMenuItem onClick={() => actions.setDisabled(node, false)}>
            <PowerIcon />
            启用
          </DropdownMenuItem>
        ) : (
          <DropdownMenuItem onClick={() => actions.setDisabled(node, true)}>
            <PowerOffIcon />
            停用
          </DropdownMenuItem>
        )}
        <DropdownMenuItem variant="destructive" onClick={() => actions.remove(node, lines, onDeleted)}>
          <Trash2Icon />
          删除节点
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  )
}
