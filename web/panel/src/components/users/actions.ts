import * as React from "react"
import { toast } from "sonner"

import { useConfirm } from "@/components/confirm"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import { copyText } from "@/lib/clipboard"
import { formatBytes, formatDate } from "@/lib/format"

import { errorText, nextResetAt, type PanelUser, subUrl } from "./shared"

/** 列表行菜单和详情里共用的用户操作。改动后调用 reload 刷新列表。 */
export function useUserActions(reload: () => Promise<void>) {
  const confirm = useConfirm()
  const onAuthError = useAuthErrorHandler()

  return React.useMemo(() => {
    /** 确认框里执行：未登录就跳登录页，其他错误交给确认框弹出并保持打开。 */
    const guarded = (fn: () => Promise<void>) => async () => {
      try {
        await fn()
      } catch (e) {
        if (!onAuthError(e)) throw e
      }
    }

    return {
      resetTraffic(u: PanelUser) {
        const next = nextResetAt(u.data_limit_reset_strategy, new Date().toISOString(), u.created_at)
        confirm({
          title: `重置 ${u.username} 的已用流量？`,
          description: `已用的 ${formatBytes(u.used_bytes)} 清零，按节点的用量明细一并删除，无法恢复。额度和到期日不变。${
            next ? `下次自动重置改为从现在算起（${formatDate(next)}）。` : ""
          }`,
          confirmText: "重置流量",
          destructive: true,
          onConfirm: guarded(async () => {
            await api.post(`/users/${u.id}/reset-traffic`, {})
            toast.success(`已重置 ${u.username} 的流量`)
            await reload()
          }),
        })
      },

      async setStatus(u: PanelUser, status: "active" | "disabled") {
        const apply = async () => {
          const r = await api.put<PanelUser>(`/users/${u.id}`, { status })
          if (status === "disabled") {
            toast.success(`已停用 ${u.username}`)
          } else {
            // 启用只改手动状态；到期、超额要另外处理才能用
            const s = r.effective_status
            toast.success(`已启用 ${u.username}`, {
              description: s === "expired" ? "账号已过期，延长到期日后才能使用。" : s === "limited" ? "流量已用完，重置流量或调高额度后才能使用。" : undefined,
            })
          }
          await reload()
        }
        if (status === "active") {
          try {
            await apply()
          } catch (e) {
            if (!onAuthError(e)) toast.error(errorText(e, "启用失败"))
          }
          return
        }
        confirm({
          title: `停用 ${u.username}？`,
          description: "订阅随即变空，所有节点不再接受这个用户的连接。数据都保留，之后可以随时启用。",
          confirmText: "停用用户",
          onConfirm: guarded(apply),
        })
      },

      remove(u: PanelUser, onDone?: () => void) {
        confirm({
          title: `删除用户 ${u.username}？`,
          description: "订阅链接立即失效，线路授权、用量记录和订阅记录一起删除，无法恢复。工单和订单会保留。",
          confirmText: "删除用户",
          destructive: true,
          onConfirm: guarded(async () => {
            await api.del(`/users/${u.id}`)
            toast.success(`已删除 ${u.username}`)
            onDone?.()
            await reload()
          }),
        })
      },

      regenerateToken(u: PanelUser) {
        confirm({
          title: "重新生成订阅令牌？",
          description: `${u.username} 现在的订阅链接和自助页链接会立即失效，用户要用新链接重新导入订阅。`,
          confirmText: "重新生成",
          destructive: true,
          onConfirm: guarded(async () => {
            await api.post(`/users/${u.id}/regenerate-sub-token`, {})
            toast.success("已生成新的订阅链接，记得发给用户")
            await reload()
          }),
        })
      },

      resetSecret(u: PanelUser) {
        confirm({
          title: "重置代理密码？",
          description: `所有节点改用新密码，${u.username} 的客户端要更新一次订阅才能重新连上。`,
          confirmText: "重置密码",
          destructive: true,
          onConfirm: guarded(async () => {
            await api.put(`/users/${u.id}/credentials`, {})
            toast.success("代理密码已重置")
            await reload()
          }),
        })
      },

      async copySubLink(u: PanelUser) {
        if (!u.sub_token) {
          toast.error("这个用户还没有订阅令牌")
          return
        }
        try {
          await copyText(subUrl(u.sub_token))
          toast.success(`已复制 ${u.username} 的订阅链接`)
        } catch {
          toast.error("复制失败，请到详情里手动复制")
        }
      },
    }
  }, [confirm, onAuthError, reload])
}

export type UserActions = ReturnType<typeof useUserActions>
