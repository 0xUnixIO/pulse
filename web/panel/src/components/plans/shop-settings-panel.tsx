import * as React from "react"
import { ExternalLinkIcon } from "lucide-react"
import { toast } from "sonner"

import { CopyButton } from "@/components/copy-button"
import { LoadError } from "@/components/load-error"
import { SecretField } from "@/components/settings/secret-field"
import { errorMessage, useLoad } from "@/components/settings/use-load"
import { StatusBadge } from "@/components/status-badge"
import { Button } from "@/components/ui/button"
import { Card, CardAction, CardContent, CardDescription, CardFooter, CardHeader, CardTitle } from "@/components/ui/card"
import { Field, FieldContent, FieldDescription, FieldError, FieldGroup, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"

type ShopSettings = { base_url: string; renewal_only: boolean }
/** 打码后的密钥，空串表示没设置。 */
type StripeSettings = { secret_key: string; webhook_secret: string }

/** Stripe 回调里处理的事件（payment/webhook.rs）。 */
const WEBHOOK_EVENTS = ["checkout.session.completed", "checkout.session.async_payment_succeeded", "invoice.paid", "customer.subscription.deleted"]

export function ShopSettingsPanel({ onStripeSaved }: { onStripeSaved: () => void }) {
  const shop = useLoad<ShopSettings>("/settings/shop")
  return (
    <div className="grid max-w-3xl gap-6">
      <ShopCard shop={shop} />
      <StripeCard baseUrl={shop.data?.base_url ?? ""} onSaved={onStripeSaved} />
    </div>
  )
}

function CardSkeleton() {
  return (
    <CardContent className="flex flex-col gap-3">
      <Skeleton className="h-8 w-full" />
      <Skeleton className="h-8 w-2/3" />
    </CardContent>
  )
}

function ShopCard({ shop }: { shop: ReturnType<typeof useLoad<ShopSettings>> }) {
  const onAuthError = useAuthErrorHandler()
  const [baseUrl, setBaseUrl] = React.useState<string | null>(null)
  const [urlError, setUrlError] = React.useState<string | null>(null)
  const [saving, setSaving] = React.useState(false)
  const [toggling, setToggling] = React.useState(false)
  const data = shop.data
  const url = baseUrl ?? data?.base_url ?? ""

  async function toggleRenewalOnly(next: boolean) {
    if (!data) return
    shop.setData({ ...data, renewal_only: next })
    setToggling(true)
    try {
      await api.put("/settings/shop", { renewal_only: next })
      toast.success(next ? "已开启仅续费：新用户不能再购买" : "已关闭仅续费：新用户可以购买")
    } catch (e) {
      shop.setData({ ...data, renewal_only: !next })
      if (!onAuthError(e)) toast.error(errorMessage(e, "保存失败"))
    } finally {
      setToggling(false)
    }
  }

  async function saveUrl(e: React.FormEvent) {
    e.preventDefault()
    const v = url.trim().replace(/\/+$/, "")
    if (v && !/^https?:\/\/[^\s/]+/.test(v)) {
      setUrlError("填完整地址，以 https:// 开头")
      document.getElementById("shop-base-url")?.focus()
      return
    }
    setSaving(true)
    try {
      await api.put("/settings/shop", { base_url: v })
      if (data) shop.setData({ ...data, base_url: v })
      setBaseUrl(null)
      toast.success("已保存商店地址")
    } catch (err) {
      if (!onAuthError(err)) toast.error(errorMessage(err, "保存失败"))
    } finally {
      setSaving(false)
    }
  }

  return (
    <Card>
      <CardHeader>
        <CardTitle>商店</CardTitle>
        <CardDescription>用户在商店页选套餐、用 Stripe 付款。</CardDescription>
        <CardAction>
          <Button variant="outline" size="sm" nativeButton={false} render={<a href="/shop" target="_blank" rel="noopener noreferrer" />}>
            <ExternalLinkIcon data-icon="inline-start" />
            打开商店
          </Button>
        </CardAction>
      </CardHeader>
      {shop.error && !data ? (
        <CardContent>
          <LoadError message={shop.error} onRetry={shop.reload} />
        </CardContent>
      ) : !data ? (
        <CardSkeleton />
      ) : (
        <form onSubmit={saveUrl} noValidate aria-label="商店设置" className="flex flex-col gap-4">
          <CardContent>
            <FieldGroup>
              <Field orientation="horizontal">
                <FieldContent>
                  <FieldLabel htmlFor="shop-renewal-only">仅续费</FieldLabel>
                  <FieldDescription>开启后不再卖给新用户，只有填了订阅链接的老用户能续费。切换立即生效。</FieldDescription>
                </FieldContent>
                <Switch id="shop-renewal-only" checked={data.renewal_only} disabled={toggling} onCheckedChange={toggleRenewalOnly} />
              </Field>
              <Field data-invalid={!!urlError || undefined}>
                <FieldLabel htmlFor="shop-base-url">商店地址</FieldLabel>
                <Input
                  id="shop-base-url"
                  type="url"
                  inputMode="url"
                  autoComplete="off"
                  autoCapitalize="none"
                  spellCheck={false}
                  className="font-mono"
                  placeholder={window.location.origin}
                  value={url}
                  aria-invalid={!!urlError || undefined}
                  aria-describedby={urlError ? "shop-base-url-error" : undefined}
                  onChange={(e) => {
                    setBaseUrl(e.target.value)
                    if (urlError) setUrlError(null)
                  }}
                />
                <FieldDescription>付款完成后 Stripe 跳回这个地址。留空时按用户访问的域名推断。</FieldDescription>
                {urlError ? <FieldError id="shop-base-url-error">{urlError}</FieldError> : null}
              </Field>
            </FieldGroup>
          </CardContent>
          <CardFooter className="justify-end">
            <Button type="submit" disabled={saving}>
              {saving ? <Spinner data-icon="inline-start" /> : null}
              保存
            </Button>
          </CardFooter>
        </form>
      )}
    </Card>
  )
}

type StripeErrors = { secret?: string; webhook?: string }

function StripeCard({ baseUrl, onSaved }: { baseUrl: string; onSaved: () => void }) {
  const onAuthError = useAuthErrorHandler()
  const stripe = useLoad<StripeSettings>("/settings/stripe")
  const [secret, setSecret] = React.useState("")
  const [webhook, setWebhook] = React.useState("")
  const [editSecret, setEditSecret] = React.useState(false)
  const [editWebhook, setEditWebhook] = React.useState(false)
  const [errors, setErrors] = React.useState<StripeErrors>({})
  const [saving, setSaving] = React.useState(false)
  const data = stripe.data

  const webhookUrl = `${(baseUrl || window.location.origin).replace(/\/+$/, "")}/webhook/stripe`
  const hasSecret = !!data?.secret_key
  const hasWebhook = !!data?.webhook_secret
  const secretOpen = !hasSecret || editSecret
  const webhookOpen = !hasWebhook || editWebhook

  async function save(e: React.FormEvent) {
    e.preventDefault()
    const s = secret.trim()
    const w = webhook.trim()
    const next: StripeErrors = {}
    if (s && /^[sr]k_test_/.test(s)) next.secret = "这是测试密钥。商店用正式环境收款，请填 sk_live_ 开头的密钥。"
    else if (s && !/^[sr]k_live_\w+$/.test(s)) next.secret = "密钥以 sk_live_ 或 rk_live_ 开头"
    if (w && !/^whsec_\w+$/.test(w)) next.webhook = "签名密钥以 whsec_ 开头"
    if (!s && !w) {
      if (secretOpen) next.secret = "请填写密钥"
      else if (webhookOpen) next.webhook = "请填写签名密钥"
    }
    setErrors(next)
    if (next.secret || next.webhook) {
      document.getElementById(next.secret ? "stripe-secret" : "stripe-webhook")?.focus()
      return
    }
    setSaving(true)
    try {
      // 空值表示不改（后端也不能用它清空密钥）
      await api.put("/settings/stripe", { secret_key: s, webhook_secret: w })
      toast.success("已保存，立即生效")
      setSecret("")
      setWebhook("")
      setEditSecret(false)
      setEditWebhook(false)
      await stripe.reload()
      if (s) onSaved()
    } catch (err) {
      if (!onAuthError(err)) toast.error(errorMessage(err, "保存失败"))
    } finally {
      setSaving(false)
    }
  }

  return (
    <Card>
      <CardHeader>
        <CardTitle>Stripe</CardTitle>
        <CardDescription>商店用 Stripe 收款。密钥保存后立即生效，不会再显示完整内容。</CardDescription>
        {data ? (
          <CardAction>
            <StatusBadge tone={hasSecret && hasWebhook ? "success" : hasSecret || hasWebhook ? "warning" : "muted"}>
              {hasSecret && hasWebhook ? "已设置" : hasSecret || hasWebhook ? "没填完" : "未设置"}
            </StatusBadge>
          </CardAction>
        ) : null}
      </CardHeader>
      {stripe.error && !data ? (
        <CardContent>
          <LoadError message={stripe.error} onRetry={stripe.reload} />
        </CardContent>
      ) : !data ? (
        <CardSkeleton />
      ) : (
        <form onSubmit={save} noValidate aria-label="Stripe 设置" className="flex flex-col gap-4">
          <CardContent>
            <FieldGroup>
              <SecretField
                id="stripe-secret"
                label="密钥"
                required
                masked={data.secret_key}
                value={secret}
                onChange={(v) => {
                  setSecret(v)
                  if (errors.secret) setErrors((e) => ({ ...e, secret: undefined }))
                }}
                editing={editSecret}
                onEditingChange={setEditSecret}
                placeholder="sk_live_…"
                description="Stripe 后台「开发者 → API 密钥」里的 Secret key，或权限够用的受限密钥（rk_live_）。"
                error={errors.secret}
              />
              <SecretField
                id="stripe-webhook"
                label="Webhook 签名密钥"
                required
                masked={data.webhook_secret}
                value={webhook}
                onChange={(v) => {
                  setWebhook(v)
                  if (errors.webhook) setErrors((e) => ({ ...e, webhook: undefined }))
                }}
                editing={editWebhook}
                onEditingChange={setEditWebhook}
                placeholder="whsec_…"
                description="添加下面的 Webhook 后，在它的详情页里能看到签名密钥。"
                error={errors.webhook}
              />
              <Field>
                <FieldLabel htmlFor="stripe-webhook-url">Webhook 地址</FieldLabel>
                <div className="flex items-center gap-2">
                  <Input id="stripe-webhook-url" readOnly className="font-mono" value={webhookUrl} onFocus={(e) => e.currentTarget.select()} />
                  <CopyButton value={webhookUrl} label="复制 Webhook 地址" variant="outline" size="icon" />
                </div>
                <FieldDescription>
                  在 Stripe 后台「开发者 → Webhooks」添加这个地址，监听：
                  {WEBHOOK_EVENTS.map((ev, i) => (
                    <React.Fragment key={ev}>
                      {i ? "、" : " "}
                      <code className="font-mono text-xs">{ev}</code>
                    </React.Fragment>
                  ))}
                  。付款成功后靠它开通账号，没配好用户付了钱也不会开通。
                </FieldDescription>
              </Field>
            </FieldGroup>
          </CardContent>
          {secretOpen || webhookOpen ? (
            <CardFooter className="justify-end">
              <Button type="submit" disabled={saving}>
                {saving ? <Spinner data-icon="inline-start" /> : null}
                保存密钥
              </Button>
            </CardFooter>
          ) : null}
        </form>
      )}
    </Card>
  )
}
