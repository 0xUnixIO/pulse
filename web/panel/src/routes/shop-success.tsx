import * as React from "react"
import { CheckCircle2Icon } from "lucide-react"

import { AuthShell } from "@/components/auth-shell"
import { CopyButton } from "@/components/copy-button"
import { Notice } from "@/components/portal/public-shell"
import { RequestError, errorText, request } from "@/components/portal/request"
import { Button } from "@/components/ui/button"
import { Field, FieldDescription, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Spinner } from "@/components/ui/spinner"

type OrderInfo = { status: "pending" | "paid" | "failed" | "expired"; sub_url?: string; portal_url?: string }

/** 付款后开通靠 Stripe 回调，可能比用户跳回来晚几秒：每 2 秒查一次，最多等 30 秒。 */
const POLL_MS = 2_000
const WAIT_MS = 30_000

type State =
  | { kind: "checking" }
  | { kind: "done"; info: OrderInfo }
  | { kind: "waiting"; info: OrderInfo }
  /** 结账页过期或创建失败，没有扣款 */
  | { kind: "unpaid" }
  /** 早就付过款：订阅链接只在付款后 15 分钟内给出 */
  | { kind: "paidEarlier" }
  | { kind: "timeout" }
  | { kind: "error"; message: string; notFound: boolean }

export default function ShopSuccessPage() {
  const [sessionId] = React.useState(() => new URLSearchParams(window.location.search).get("session_id") ?? "")
  const [state, setState] = React.useState<State>({ kind: "checking" })
  const [attempt, setAttempt] = React.useState(0)

  React.useEffect(() => {
    if (!sessionId) return
    let cancelled = false
    let timer: ReturnType<typeof setTimeout> | undefined
    const started = Date.now()
    setState({ kind: "checking" })

    async function poll() {
      try {
        const info = await request<OrderInfo>(`/v1/shop/order-info?session_id=${encodeURIComponent(sessionId)}`)
        if (cancelled) return
        if (info.sub_url) return setState({ kind: "done", info })
        if (info.status === "expired" || info.status === "failed") return setState({ kind: "unpaid" })
        if (info.status === "paid") return setState({ kind: "paidEarlier" })
        if (Date.now() - started >= WAIT_MS) return setState({ kind: "timeout" })
        setState({ kind: "waiting", info })
        timer = setTimeout(poll, POLL_MS)
      } catch (e) {
        if (cancelled) return
        const notFound = e instanceof RequestError && e.status === 404
        setState({ kind: "error", message: errorText(e, "查询订单失败"), notFound })
      }
    }
    poll()
    return () => {
      cancelled = true
      clearTimeout(timer)
    }
  }, [sessionId, attempt])

  const backToShop = (
    <Button variant="outline" className="h-10 w-full" nativeButton={false} render={<a href="/shop" />}>
      返回商店
    </Button>
  )
  const retry = (
    <Button className="h-10 w-full" onClick={() => setAttempt((n) => n + 1)}>
      再查一次
    </Button>
  )

  if (!sessionId) {
    return (
      <AuthShell title="找不到付款信息" description="这个页面要从付款完成后的跳转进入。如果还没付款，请回商店下单。">
        {backToShop}
      </AuthShell>
    )
  }

  if (state.kind === "checking" || state.kind === "waiting") {
    return (
      <AuthShell title={state.kind === "checking" ? "正在确认付款" : "付款成功，正在开通"} description="通常几秒钟就好，请不要关闭页面。">
        <div className="flex justify-center py-4" role="status" aria-live="polite">
          <Spinner className="size-6" />
          <span className="sr-only">正在查询</span>
        </div>
      </AuthShell>
    )
  }

  if (state.kind === "timeout") {
    return (
      <AuthShell title="还没查到开通结果" description="付款结果可能会晚一点到。">
        <div className="flex flex-col gap-3">
          <p className="text-sm text-pretty text-muted-foreground">
            稍等一两分钟再查一次。续费的话，可以直接打开原来的个人主页看到期时间有没有变。如果 15 分钟后还没有结果，请联系客服，并把这个页面的网址发给客服。
          </p>
          {retry}
          {backToShop}
        </div>
      </AuthShell>
    )
  }

  if (state.kind === "unpaid") {
    return (
      <AuthShell title="这笔订单没有付款" description="付款页已经过期，没有扣款。需要的话回商店重新下单。">
        {backToShop}
      </AuthShell>
    )
  }

  if (state.kind === "paidEarlier") {
    return (
      <AuthShell title="这笔订单已经开通" description="为了安全，订阅链接只在付款后 15 分钟内显示在这里。">
        <div className="flex flex-col gap-3">
          <p className="text-sm text-pretty text-muted-foreground">
            续费的话，原来的订阅链接继续用就行。新开的账户找不到订阅链接，请联系客服，并把这个页面的网址发给客服。
          </p>
          {backToShop}
        </div>
      </AuthShell>
    )
  }

  if (state.kind === "error") {
    return (
      <AuthShell title={state.notFound ? "没有找到这笔订单" : "查询订单失败"} description={state.notFound ? "付款链接可能不完整，或者订单已经过期。" : state.message}>
        <div className="flex flex-col gap-2">
          {retry}
          {backToShop}
        </div>
      </AuthShell>
    )
  }

  const { info } = state
  const subUrl = info.sub_url ?? ""

  return (
    <AuthShell title="付款成功" description="账户已开通，按下面两步开始使用。">
      <div className="flex flex-col gap-5">
        <div className="flex justify-center text-success" aria-hidden>
          <CheckCircle2Icon className="size-10" />
        </div>
        <Field>
          <FieldLabel htmlFor="success-sub">1. 复制订阅链接，导入客户端</FieldLabel>
          <Input id="success-sub" readOnly value={subUrl} className="font-mono text-xs md:text-xs" onFocus={(e) => e.currentTarget.select()} />
          <CopyButton value={subUrl} variant="default" size="lg" className="h-11 w-full text-base">
            复制订阅链接
          </CopyButton>
        </Field>
        {info.portal_url ? (
          <Field>
            <FieldLabel>2. 收藏个人主页</FieldLabel>
            <FieldDescription>在个人主页可以看用量、续费、联系客服。</FieldDescription>
            <Button variant="outline" className="h-10 w-full" nativeButton={false} render={<a href={info.portal_url} />}>
              打开个人主页
            </Button>
          </Field>
        ) : null}
        <Notice tone="warning" title="现在就保存好这两个链接">
          它们相当于你的账户密码，不要发给别人。这个页面过一会儿就不再显示链接了。
        </Notice>
      </div>
    </AuthShell>
  )
}
