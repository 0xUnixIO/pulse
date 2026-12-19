import * as React from "react"
import { MinusIcon, PlusIcon } from "lucide-react"

import { Notice, TOUCH } from "@/components/portal/public-shell"
import { RequestError, errorText, extractToken, request } from "@/components/portal/request"
import { Button } from "@/components/ui/button"
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog"
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldError,
  FieldGroup,
  FieldLabel,
  FieldLegend,
  FieldSet,
  FieldTitle,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput } from "@/components/ui/input-group"
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group"
import { Spinner } from "@/components/ui/spinner"

import { MAX_QUANTITY, type ShopPlan, durationText, formatPrice, stockLeft, trafficText } from "./plans"

/** 从个人主页“续费”进来时已经确认过的账户。 */
export type RenewAccount = { token: string; username: string }

export function CheckoutDialog({
  plan,
  onOpenChange,
  renewalOnly,
  account,
  onStockChanged,
}: {
  plan: ShopPlan | null
  onOpenChange: (open: boolean) => void
  renewalOnly: boolean
  account: RenewAccount | null
  /** 下单时发现库存变了，让商店页重新读套餐。 */
  onStockChanged: () => void
}) {
  const [busy, setBusy] = React.useState(false)
  return (
    <Dialog open={!!plan} onOpenChange={(o) => !busy && onOpenChange(o)}>
      <DialogContent className="max-h-[90svh] overflow-y-auto sm:max-w-md">
        {plan ? (
          <CheckoutForm key={plan.id} plan={plan} renewalOnly={renewalOnly} account={account} onBusy={setBusy} onCancel={() => onOpenChange(false)} onStockChanged={onStockChanged} />
        ) : null}
      </DialogContent>
    </Dialog>
  )
}

type Mode = "new" | "renew"

function CheckoutForm({
  plan,
  renewalOnly,
  account,
  onBusy,
  onCancel,
  onStockChanged,
}: {
  plan: ShopPlan
  renewalOnly: boolean
  account: RenewAccount | null
  onBusy: (busy: boolean) => void
  onCancel: () => void
  onStockChanged: () => void
}) {
  const [mode, setMode] = React.useState<Mode>(account || renewalOnly ? "renew" : "new")
  const [qtyText, setQtyText] = React.useState("1")
  const [link, setLink] = React.useState("")
  const [errors, setErrors] = React.useState<{ qty?: string; link?: string }>({})
  const [submitError, setSubmitError] = React.useState<string | null>(null)
  const [submitting, setSubmitting] = React.useState(false)
  const qtyRef = React.useRef<HTMLInputElement>(null)
  const linkRef = React.useRef<HTMLInputElement>(null)

  const left = stockLeft(plan)
  const max = Math.max(1, Math.min(MAX_QUANTITY, left ?? MAX_QUANTITY))
  const parsed = /^\d+$/.test(qtyText.trim()) ? Number(qtyText.trim()) : NaN
  const qty = Number.isInteger(parsed) && parsed >= 1 && parsed <= max ? parsed : null
  const units = qty ?? 1
  const renewing = mode === "renew"
  const needsLink = renewing && !account

  function setQty(n: number) {
    setQtyText(String(Math.min(max, Math.max(1, n))))
    if (errors.qty) setErrors((x) => ({ ...x, qty: undefined }))
  }

  async function submit(e: React.FormEvent) {
    e.preventDefault()
    const token = account?.token ?? (needsLink ? extractToken(link) : "")
    const next = {
      qty: qty ? undefined : `请输入 1 到 ${max} 之间的整数`,
      link: needsLink && !link.trim() ? "请粘贴你的订阅链接" : needsLink && !token ? "看起来不是订阅链接，请检查是否复制完整" : undefined,
    }
    if (next.qty || next.link) {
      setErrors(next)
      ;(next.qty ? qtyRef : linkRef).current?.focus()
      return
    }
    setSubmitError(null)
    setSubmitting(true)
    onBusy(true)
    try {
      const body: Record<string, unknown> = { plan_id: plan.id, quantity: qty }
      if (renewing) body.sub_token = token
      const r = await request<{ url?: string }>("/shop/checkout", { json: body })
      if (!r.url) throw new Error("没有拿到付款页面，请稍后再试")
      // 跳去 Stripe 付款；保持“进行中”直到页面离开
      window.location.assign(r.url)
    } catch (err) {
      setSubmitting(false)
      onBusy(false)
      if (err instanceof RequestError && err.status === 403 && /订阅链接无效/.test(err.raw) && needsLink) {
        setErrors({ link: "找不到这个订阅链接对应的账户，请检查后重试" })
        linkRef.current?.focus()
        return
      }
      if (err instanceof RequestError && err.status === 409) onStockChanged()
      setSubmitError(errorText(err, "下单失败，请重试"))
    }
  }

  const total = formatPrice(plan.price_cents * units, plan.currency)

  return (
    <>
      <DialogHeader>
        <DialogTitle>
          {renewing ? "续费" : "购买"}「{plan.name}」
        </DialogTitle>
        <DialogDescription>
          每份 {formatPrice(plan.price_cents, plan.currency)}：{trafficText(plan.traffic_limit)}，{durationText(plan.duration_days)}
        </DialogDescription>
      </DialogHeader>
      <form id="checkout" onSubmit={submit} noValidate aria-label="确认订单">
        <FieldGroup className="gap-5">
          {account ? (
            <Notice title={`续费到 ${account.username}`}>付款后自动加到这个账户上，订阅链接不变。</Notice>
          ) : renewalOnly ? (
            <Notice tone="warning" title="目前只开放老用户续费">请粘贴你的订阅链接，付款后续到对应的账户。</Notice>
          ) : (
            <FieldSet>
              <FieldLegend variant="label">开通方式</FieldLegend>
              <RadioGroup value={mode} onValueChange={(v) => setMode(v as Mode)}>
                <FieldLabel htmlFor="checkout-mode-new">
                  <Field orientation="horizontal">
                    <FieldContent>
                      <FieldTitle>开一个新账户</FieldTitle>
                      <FieldDescription>付款后得到新的订阅链接</FieldDescription>
                    </FieldContent>
                    <RadioGroupItem value="new" id="checkout-mode-new" />
                  </Field>
                </FieldLabel>
                <FieldLabel htmlFor="checkout-mode-renew">
                  <Field orientation="horizontal">
                    <FieldContent>
                      <FieldTitle>续费已有账户</FieldTitle>
                      <FieldDescription>流量和时长加到你现在的账户上</FieldDescription>
                    </FieldContent>
                    <RadioGroupItem value="renew" id="checkout-mode-renew" />
                  </Field>
                </FieldLabel>
              </RadioGroup>
            </FieldSet>
          )}

          {needsLink ? (
            <Field data-invalid={!!errors.link || undefined}>
              <FieldLabel htmlFor="checkout-link">
                订阅链接 <span className="text-destructive" aria-hidden>*</span>
              </FieldLabel>
              <Input
                ref={linkRef}
                id="checkout-link"
                required
                inputMode="url"
                autoComplete="off"
                autoCapitalize="none"
                autoCorrect="off"
                spellCheck={false}
                placeholder="https://…/sub/…"
                className="pointer-coarse:h-10"
                value={link}
                aria-invalid={!!errors.link || undefined}
                aria-describedby={errors.link ? "checkout-link-error" : "checkout-link-desc"}
                onChange={(e) => {
                  setLink(e.target.value)
                  if (errors.link) setErrors((x) => ({ ...x, link: undefined }))
                }}
              />
              {errors.link ? (
                <FieldError id="checkout-link-error">{errors.link}</FieldError>
              ) : (
                <FieldDescription id="checkout-link-desc">在个人主页或客户端里能找到；个人主页链接（…/user/…）也可以。</FieldDescription>
              )}
            </Field>
          ) : null}

          <Field data-invalid={!!errors.qty || undefined}>
            <FieldLabel htmlFor="checkout-qty">份数</FieldLabel>
            <InputGroup className="w-36 pointer-coarse:h-10">
              <InputGroupAddon align="inline-start">
                <InputGroupButton size="icon-xs" aria-label="少买一份" disabled={units <= 1} onClick={() => setQty(units - 1)}>
                  <MinusIcon />
                </InputGroupButton>
              </InputGroupAddon>
              <InputGroupInput
                ref={qtyRef}
                id="checkout-qty"
                inputMode="numeric"
                autoComplete="off"
                className="text-center tabular-nums"
                value={qtyText}
                aria-invalid={!!errors.qty || undefined}
                aria-describedby={errors.qty ? "checkout-qty-error" : "checkout-qty-desc"}
                onChange={(e) => {
                  setQtyText(e.target.value)
                  if (errors.qty) setErrors((x) => ({ ...x, qty: undefined }))
                }}
              />
              <InputGroupAddon align="inline-end">
                <InputGroupButton size="icon-xs" aria-label="多买一份" disabled={units >= max} onClick={() => setQty(units + 1)}>
                  <PlusIcon />
                </InputGroupButton>
              </InputGroupAddon>
            </InputGroup>
            {errors.qty ? (
              <FieldError id="checkout-qty-error">{errors.qty}</FieldError>
            ) : (
              <FieldDescription id="checkout-qty-desc">
                {units > 1
                  ? `共 ${trafficText(plan.traffic_limit, units)}，${durationText(plan.duration_days, units)}。`
                  : `买多份时流量和时长按份数累加，最多 ${max} 份。`}
              </FieldDescription>
            )}
          </Field>

          {renewing ? (
            <p className="text-sm text-pretty text-muted-foreground">
              续费后：
              {plan.duration_days > 0 ? `到期时间在原来的基础上顺延 ${durationText(plan.duration_days, units)}；` : "账户变为长期有效；"}
              {plan.traffic_limit > 0 ? `没用完的流量保留，再加上 ${trafficText(plan.traffic_limit, units)}。` : "流量不再限制。"}
            </p>
          ) : null}

          <div className="flex flex-col gap-1 rounded-lg border bg-muted/40 px-4 py-3">
            <div className="flex items-center justify-between">
              <span className="text-sm text-muted-foreground">合计</span>
              <span className="text-lg font-semibold">{total}</span>
            </div>
            <p className="text-xs text-muted-foreground">下一步跳转到 Stripe 付款页面。</p>
          </div>

          {submitError ? (
            <Notice tone="destructive" role="alert" title="没能下单">
              {submitError}
            </Notice>
          ) : null}
        </FieldGroup>
      </form>
      <DialogFooter>
        <Button type="button" variant="outline" className={TOUCH} disabled={submitting} onClick={onCancel}>
          取消
        </Button>
        <Button type="submit" form="checkout" className={TOUCH} disabled={submitting}>
          {submitting ? <Spinner data-icon="inline-start" /> : null}
          去付款 {total}
        </Button>
      </DialogFooter>
    </>
  )
}
