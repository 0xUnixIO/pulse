import * as React from "react"
import { Link, useNavigate, useParams } from "@tanstack/react-router"
import { toast } from "sonner"

import { AuthShell } from "@/components/auth-shell"
import { useConfirm } from "@/components/confirm"
import { LoadError } from "@/components/load-error"
import { AccountSummary, AccountSummarySkeleton } from "@/components/portal/account-summary"
import { Announcements } from "@/components/portal/announcements"
import { expiryAfterReset, portalApi, resetBlocker, subscriptionUrl } from "@/components/portal/api"
import { LinesPanel } from "@/components/portal/lines-panel"
import { PublicShell, TOUCH } from "@/components/portal/public-shell"
import { RequestError } from "@/components/portal/request"
import { SettingsPanel } from "@/components/portal/settings-panel"
import { TicketsPanel } from "@/components/portal/tickets-panel"
import { UsagePanel } from "@/components/portal/usage-panel"
import { useResource } from "@/components/portal/use-resource"
import { Button } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { formatBytes, formatDate } from "@/lib/format"

type Tab = "usage" | "lines" | "tickets" | "settings"

/** 用户自助页 /user/<订阅令牌>：不用登录，路径里的令牌就是凭据。 */
export default function UserPage() {
  const { token } = useParams({ from: "/user/$token" })
  const navigate = useNavigate()
  const confirm = useConfirm()
  const api = React.useMemo(() => portalApi(token), [token])

  const info = useResource(api.info, token)
  const daily = useResource(api.daily, token)
  // 用量页选中的日期（UTC），null 是整个周期
  const [day, setDay] = React.useState<string | null>(null)
  const nodes = useResource(() => api.nodes(day), `${token}:${day ?? ""}`)
  const hosts = useResource(api.hosts, token)
  const tickets = useResource(api.tickets, token)

  const [tab, setTab] = React.useState<Tab>("usage")
  const [composing, setComposing] = React.useState(false)
  const tabsRef = React.useRef<HTMLDivElement>(null)

  const subUrl = subscriptionUrl(token)
  const renewHref = `/shop?sub_token=${encodeURIComponent(token)}`
  const username = info.data?.username

  React.useEffect(() => {
    if (username) document.title = `${username} · Pulse`
  }, [username])

  function resetTraffic() {
    const d = info.data
    if (!d) return
    const blocker = resetBlocker(d)
    if (blocker || !d.expire_at) {
      toast.error(blocker ?? "现在不能重置流量")
      return
    }
    confirm({
      title: "重置流量？",
      description: `已用的 ${formatBytes(d.upload_bytes + d.download_bytes)} 会清零，到期时间从 ${formatDate(d.expire_at)} 提前到 ${formatDate(expiryAfterReset(d.expire_at))}。本期每天和各服务器的用量记录也会一起清空，不能撤销。`,
      confirmText: "重置流量",
      destructive: true,
      onConfirm: async () => {
        await api.resetTraffic()
        toast.success("流量已重置")
        await Promise.all([info.reload(), daily.reload(), nodes.reload()])
      },
    })
  }

  function resetLink() {
    confirm({
      title: "更换订阅链接？",
      description: "旧的订阅链接和这个页面的地址会马上失效。换完后要在每台设备上重新导入新链接，并重新收藏这个页面。",
      confirmText: "更换订阅链接",
      destructive: true,
      onConfirm: async () => {
        const r = await api.resetToken()
        toast.success("订阅链接已更换，请在所有设备上重新导入")
        navigate({ to: "/user/$token", params: { token: r.token }, replace: true })
      },
    })
  }

  function openSettings() {
    setTab("settings")
    tabsRef.current?.scrollIntoView({ block: "start" })
  }

  function contactSupport() {
    setTab("tickets")
    setComposing(true)
  }

  if (info.error instanceof RequestError && info.error.status === 404) {
    return (
      <AuthShell title="链接无效" description="找不到这个账户。链接可能已经更换过，或者复制时少了几个字符。">
        <div className="flex flex-col gap-2">
          <Button className="h-10 w-full" nativeButton={false} render={<Link to="/user" />}>
            重新登录
          </Button>
          <Button variant="outline" className="h-10 w-full" nativeButton={false} render={<a href="/shop" />}>
            去商店看看
          </Button>
        </div>
      </AuthShell>
    )
  }

  const replied = tickets.data?.filter((t) => t.status === "replied").length ?? 0

  return (
    <PublicShell
      actions={
        <Button variant="outline" size="sm" className={TOUCH} nativeButton={false} render={<a href={renewHref} />}>
          续费
        </Button>
      }
    >
      {info.error && !info.data ? (
        <LoadError message={info.error.message} onRetry={info.reload} />
      ) : !info.data ? (
        <>
          <AccountSummarySkeleton />
          <Skeleton className="h-10 w-full" />
          <Skeleton className="h-64 w-full" />
        </>
      ) : (
        <>
          <AccountSummary info={info.data} subUrl={subUrl} renewHref={renewHref} onResetTraffic={resetTraffic} onContactSupport={contactSupport} onOpenSettings={openSettings} />
          {info.data.announcements?.length ? <Announcements items={info.data.announcements} /> : null}
          <Tabs ref={tabsRef} value={tab} onValueChange={(v) => setTab(v as Tab)} className="gap-3">
            <TabsList className="w-full group-data-horizontal/tabs:h-10">
              <TabsTrigger value="usage">用量</TabsTrigger>
              <TabsTrigger value="lines">线路</TabsTrigger>
              <TabsTrigger value="tickets">
                工单
                {replied ? (
                  <span className="rounded-full bg-primary px-1.5 text-xs leading-5 text-primary-foreground tabular-nums">
                    {replied}
                    <span className="sr-only"> 条新回复</span>
                  </span>
                ) : null}
              </TabsTrigger>
              <TabsTrigger value="settings">设置</TabsTrigger>
            </TabsList>
            <TabsContent value="usage">
              <UsagePanel daily={daily} nodes={nodes} day={day} onDayChange={setDay} />
            </TabsContent>
            <TabsContent value="lines">
              <LinesPanel hosts={hosts} api={api} />
            </TabsContent>
            <TabsContent value="tickets">
              <TicketsPanel tickets={tickets} api={api} composing={composing} setComposing={setComposing} />
            </TabsContent>
            <TabsContent value="settings">
              <SettingsPanel
                info={info.data}
                api={api}
                onInfoChanged={(usageToo) => {
                  info.reload()
                  if (usageToo) {
                    daily.reload()
                    nodes.reload()
                  }
                }}
                onResetTraffic={resetTraffic}
                onResetLink={resetLink}
              />
            </TabsContent>
          </Tabs>
        </>
      )}
    </PublicShell>
  )
}
