import * as React from "react"
import { toast } from "sonner"

import { useConfirm } from "@/components/confirm"
import { Button } from "@/components/ui/button"
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { Field, FieldContent, FieldDescription, FieldLabel } from "@/components/ui/field"
import { Switch } from "@/components/ui/switch"

import { type PortalApi, type PortalInfo, nextPeriodBlocker } from "./api"
import { TOUCH } from "./public-shell"
import { errorText } from "./request"

export function SettingsPanel({
  info,
  api,
  onInfoChanged,
  onStartNextPeriod,
  onResetLink,
}: {
  info: PortalInfo
  api: PortalApi
  /** 账户信息和用量可能变了，要重新读。 */
  onInfoChanged: (usageToo: boolean) => void
  onStartNextPeriod: () => void
  onResetLink: () => void
}) {
  const confirm = useConfirm()
  const [saving, setSaving] = React.useState(false)
  const blocker = nextPeriodBlocker(info)

  /** 出错时抛出，由调用方提示（确认框会自己弹错误）。 */
  async function apply(enabled: boolean) {
    setSaving(true)
    try {
      const r = await api.setAutoReset(enabled)
      toast.success(r.started ? "已开启，下一期已开始" : enabled ? "已开启自动开始下一期" : "已关闭自动开始下一期")
      onInfoChanged(r.started)
    } finally {
      setSaving(false)
    }
  }

  function toggleAuto(enabled: boolean) {
    // 流量已经用完时打开开关，后端会马上开始下一期：先说清楚
    if (enabled && info.status === "limited" && !blocker) {
      confirm({
        title: "开启并马上开始下一期？",
        description: "你的流量已经用完。开启后会立即开始下一期，本期剩下的天数作废。",
        confirmText: "开启并开始",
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
          <CardDescription>
            买多份或提前续费时，每一份是单独的一期：上一期满了自动开始，没用完的流量带到下一期。流量提前用完，也可以提前开始，本期剩下的天数作废。
          </CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-5">
          <Field orientation="horizontal">
            <FieldContent>
              <FieldLabel htmlFor="auto-reset">自动开始下一期</FieldLabel>
              <FieldDescription>流量一用完就开始下一期，不用手动操作；没有待开始的期时，线路照常暂停。</FieldDescription>
            </FieldContent>
            <Switch id="auto-reset" checked={info.auto_traffic_reset} disabled={saving} onCheckedChange={toggleAuto} />
          </Field>
          <div className="flex flex-col gap-2 border-t pt-4">
            <div>
              <p className="text-sm font-medium">手动开始</p>
              <p className="text-sm text-muted-foreground">{blocker ?? `还有 ${info.queued_periods} 期待开始，现在就可以开始下一期。`}</p>
            </div>
            <Button variant="outline" className={`self-start ${TOUCH}`} disabled={!!blocker} onClick={onStartNextPeriod}>
              开始下一期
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
