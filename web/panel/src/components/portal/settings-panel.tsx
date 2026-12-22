import * as React from "react"
import { toast } from "sonner"

import { useConfirm } from "@/components/confirm"
import { Button } from "@/components/ui/button"
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { Field, FieldContent, FieldDescription, FieldLabel } from "@/components/ui/field"
import { Switch } from "@/components/ui/switch"

import { type PortalApi, type PortalInfo, RESET_COST_DAYS, resetBlocker } from "./api"
import { TOUCH } from "./public-shell"
import { errorText } from "./request"

export function SettingsPanel({
  info,
  api,
  onInfoChanged,
  onResetTraffic,
  onResetLink,
}: {
  info: PortalInfo
  api: PortalApi
  /** 账户信息和用量可能变了，要重新读。 */
  onInfoChanged: (usageToo: boolean) => void
  onResetTraffic: () => void
  onResetLink: () => void
}) {
  const confirm = useConfirm()
  const [saving, setSaving] = React.useState(false)
  const blocker = resetBlocker(info)

  /** 出错时抛出，由调用方提示（确认框会自己弹错误）。 */
  async function apply(enabled: boolean) {
    setSaving(true)
    try {
      const r = await api.setAutoReset(enabled)
      toast.success(r.reset ? `已开启，流量已重置，到期时间提前了 ${RESET_COST_DAYS} 天` : enabled ? "已开启流量用完自动重置" : "已关闭流量用完自动重置")
      onInfoChanged(r.reset)
    } finally {
      setSaving(false)
    }
  }

  function toggleAuto(enabled: boolean) {
    // 流量已经用完时打开开关，后端会马上重置一次：先说清楚
    if (enabled && info.status === "limited" && !blocker) {
      confirm({
        title: "开启并马上重置流量？",
        description: `你的流量已经用完。开启后会立即重置一次：已用流量清零，到期时间提前 ${RESET_COST_DAYS} 天。`,
        confirmText: "开启并重置",
        onConfirm: () => apply(true),
      })
      return
    }
    apply(enabled).catch((e) => toast.error(errorText(e, "保存失败，请重试")))
  }

  return (
    <div className="flex flex-col gap-4">
      <Card>
        <CardHeader>
          <CardTitle>流量用完时</CardTitle>
          <CardDescription>可以用有效期换流量：每次扣 {RESET_COST_DAYS} 天有效期，已用流量清零。剩余有效期要超过 {RESET_COST_DAYS} 天才行。</CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-5">
          <Field orientation="horizontal" data-disabled={!info.expire_at || undefined}>
            <FieldContent>
              <FieldLabel htmlFor="auto-reset">流量用完自动重置</FieldLabel>
              <FieldDescription>
                {info.expire_at
                  ? `流量一用完就自动重置，不用手动操作；条件不满足时线路照常暂停。`
                  : "长期有效的账户不支持。"}
              </FieldDescription>
            </FieldContent>
            <Switch
              id="auto-reset"
              checked={info.auto_traffic_reset}
              disabled={saving || (!info.expire_at && !info.auto_traffic_reset)}
              onCheckedChange={toggleAuto}
            />
          </Field>
          <div className="flex flex-col gap-2 border-t pt-4">
            <div>
              <p className="text-sm font-medium">手动重置</p>
              <p className="text-sm text-muted-foreground">{blocker ?? `马上清零已用流量，到期时间提前 ${RESET_COST_DAYS} 天。`}</p>
            </div>
            <Button variant="outline" className={`self-start ${TOUCH}`} disabled={!!blocker} onClick={onResetTraffic}>
              重置流量
            </Button>
          </div>
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <CardTitle>更换订阅链接</CardTitle>
          <CardDescription>
            订阅链接泄露给别人时用：换成新链接，旧链接马上失效。所有设备都要重新导入，这个页面的地址也会跟着变。
          </CardDescription>
        </CardHeader>
        <CardContent>
          <Button variant="destructive" className={TOUCH} onClick={onResetLink}>
            更换订阅链接
          </Button>
        </CardContent>
      </Card>
    </div>
  )
}
