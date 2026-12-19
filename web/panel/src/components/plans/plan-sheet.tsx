import * as React from "react"
import { Link } from "@tanstack/react-router"
import { RotateCwIcon } from "lucide-react"
import { toast } from "sonner"

import { Callout } from "@/components/settings/callout"
import { errorMessage } from "@/components/settings/use-load"
import { Button } from "@/components/ui/button"
import {
  Combobox,
  ComboboxChip,
  ComboboxChips,
  ComboboxChipsInput,
  ComboboxContent,
  ComboboxEmpty,
  ComboboxInput,
  ComboboxItem,
  ComboboxList,
  ComboboxValue,
  useComboboxAnchor,
} from "@/components/ui/combobox"
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldError,
  FieldGroup,
  FieldLabel,
  FieldLegend,
  FieldSeparator,
  FieldSet,
  FieldTitle,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { InputGroup, InputGroupAddon, InputGroupInput } from "@/components/ui/input-group"
import { Item, ItemContent, ItemDescription, ItemTitle } from "@/components/ui/item"
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Sheet, SheetContent, SheetDescription, SheetFooter, SheetHeader, SheetTitle } from "@/components/ui/sheet"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
import { Textarea } from "@/components/ui/textarea"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import { GiB } from "@/lib/format"
import type { UserGroup } from "@/lib/types"

import {
  centsToInput,
  formatMoney,
  inputToCents,
  minorDigits,
  type Plan,
  type PlanKind,
  planKind,
  RESET_ITEMS,
  splitIds,
  type StripePrice,
} from "./model"

export type PricesState =
  | { status: "idle" | "loading" }
  | { status: "ready"; prices: StripePrice[] }
  | { status: "error"; message: string; notConfigured: boolean }

export type PlanSheetState = { plan: Plan | null; template: Plan | null } | null

const CURRENCIES = ["usd", "eur", "gbp", "hkd", "cny", "jpy", "sgd"]

export function PlanSheet({
  state,
  groups,
  prices,
  onLoadPrices,
  nextSort,
  onOpenChange,
  onSaved,
  onGoShopSettings,
}: {
  state: PlanSheetState
  groups: UserGroup[]
  prices: PricesState
  onLoadPrices: () => void
  nextSort: number
  onOpenChange: (open: boolean) => void
  onSaved: () => Promise<void>
  onGoShopSettings: () => void
}) {
  const plan = state?.plan ?? null
  return (
    <Sheet open={!!state} onOpenChange={onOpenChange}>
      <SheetContent className="gap-0 data-[side=right]:w-full data-[side=right]:sm:max-w-xl">
        <SheetHeader className="border-b">
          <SheetTitle>{plan ? plan.name : "新建套餐"}</SheetTitle>
          <SheetDescription>{plan ? "改动只影响之后的购买和续费，已开通的用户不变。" : "保存后套餐会按「上架」开关出现在商店里。"}</SheetDescription>
        </SheetHeader>
        {state ? (
          <PlanForm
            key={plan?.id ?? `new-${state.template?.id ?? ""}`}
            plan={plan}
            template={state.template}
            groups={groups}
            prices={prices}
            onLoadPrices={onLoadPrices}
            nextSort={nextSort}
            onSaved={onSaved}
            onGoShopSettings={onGoShopSettings}
          />
        ) : null}
      </SheetContent>
    </Sheet>
  )
}

type Form = {
  name: string
  description: string
  sortOrder: string
  priceId: string
  price: string
  currency: string
  kind: PlanKind
  traffic: string
  days: string
  reset: string
  groups: UserGroup[]
  limited: boolean
  stock: string
  enabled: boolean
}

type ErrorKey = "name" | "priceId" | "price" | "traffic" | "days" | "stock" | "sortOrder"

/** 字段 → 输入框 id，校验失败时把焦点移过去。 */
const FIELD_ID: Record<ErrorKey, string> = {
  name: "plan-name",
  priceId: "plan-price-id",
  price: "plan-price",
  traffic: "plan-traffic",
  days: "plan-days",
  stock: "plan-stock",
  sortOrder: "plan-sort",
}

function initialForm(plan: Plan | null, template: Plan | null, groups: UserGroup[], nextSort: number): Form {
  const src = plan ?? template
  const ids = src ? splitIds(src.user_group_ids) : []
  const currency = src?.currency || "usd"
  return {
    name: plan?.name ?? (template ? `${template.name} 副本` : ""),
    description: src?.description ?? "",
    sortOrder: String(plan ? plan.sort_order : nextSort),
    priceId: src?.stripe_price_id ?? "",
    price: src ? centsToInput(src.price_cents, currency) : "",
    currency,
    kind: src ? planKind(src) : "one_time",
    traffic: src && src.traffic_limit > 0 ? String(Number((src.traffic_limit / GiB).toFixed(4))) : "",
    days: src ? String(src.duration_days) : "30",
    reset: src?.data_limit_reset_strategy || "no_reset",
    groups: groups.filter((g) => ids.includes(g.id)),
    limited: !!src && src.stock_limit !== -1,
    stock: src && src.stock_limit !== -1 ? String(src.stock_limit) : "",
    enabled: src?.enabled ?? true,
  }
}

function priceLabel(p: StripePrice): string {
  const name = p.product_name || p.nickname || p.id
  return `${name} · ${formatMoney(p.unit_amount, p.currency)} · ${p.recurring ? "订阅" : "一次性"}`
}

function PlanForm({
  plan,
  template,
  groups,
  prices,
  onLoadPrices,
  nextSort,
  onSaved,
  onGoShopSettings,
}: {
  plan: Plan | null
  template: Plan | null
  groups: UserGroup[]
  prices: PricesState
  onLoadPrices: () => void
  nextSort: number
  onSaved: () => Promise<void>
  onGoShopSettings: () => void
}) {
  const onAuthError = useAuthErrorHandler()
  const [form, setForm] = React.useState<Form>(() => initialForm(plan, template, groups, nextSort))
  const [errors, setErrors] = React.useState<Partial<Record<ErrorKey, string>>>({})
  const [saving, setSaving] = React.useState(false)
  const groupsAnchor = useComboboxAnchor()

  React.useEffect(() => {
    if (prices.status === "idle") onLoadPrices()
  }, [prices.status, onLoadPrices])

  function set<K extends keyof Form>(key: K, value: Form[K]) {
    setForm((f) => ({ ...f, [key]: value }))
    if (key in FIELD_ID && errors[key as ErrorKey]) setErrors((e) => ({ ...e, [key]: undefined }))
  }

  // Stripe 价格列表里找当前填的价格；找不到（已归档或填错）时补一项，免得选择框里看不到它
  const priceItems = React.useMemo(() => {
    if (prices.status !== "ready") return []
    const id = form.priceId.trim()
    if (!id || prices.prices.some((p) => p.id === id)) return prices.prices
    return [{ id, nickname: "", product_name: `${id}（Stripe 里找不到）`, unit_amount: 0, currency: "", recurring: false }, ...prices.prices]
  }, [prices, form.priceId])
  const listed = prices.status === "ready" ? prices.prices.find((p) => p.id === form.priceId.trim()) : undefined
  const selectedPrice = priceItems.find((p) => p.id === form.priceId.trim()) ?? null

  function applyPrice(p: StripePrice) {
    setForm((f) => ({
      ...f,
      priceId: p.id,
      price: centsToInput(p.unit_amount, p.currency),
      currency: p.currency.toLowerCase(),
      kind: p.recurring ? "subscription" : "one_time",
    }))
    setErrors((e) => ({ ...e, priceId: undefined, price: undefined }))
  }

  const cents = inputToCents(form.price, form.currency)
  const mismatch =
    listed &&
    (cents !== listed.unit_amount || form.currency !== listed.currency.toLowerCase() || form.kind !== (listed.recurring ? "subscription" : "one_time"))

  const currencyItems = (CURRENCIES.includes(form.currency) ? CURRENCIES : [form.currency, ...CURRENCIES]).map((c) => ({ label: c.toUpperCase(), value: c }))

  function validate() {
    const e: Partial<Record<ErrorKey, string>> = {}
    if (!form.name.trim()) e.name = "请填写名称"
    const priceId = form.priceId.trim()
    if (priceId && !/^price_[A-Za-z0-9]+$/.test(priceId)) e.priceId = "Stripe 价格 ID 以 price_ 开头，如 price_1Abc…"
    if (!form.price.trim()) e.price = "请填写售价"
    else if (cents === null) e.price = minorHint(form.currency)
    const traffic = form.traffic.trim()
    if (traffic && !(Number(traffic) >= 0)) e.traffic = "填一个不小于 0 的数字，留空表示不限"
    if (!/^\d+$/.test(form.days.trim())) e.days = "填整数天数，0 表示永久"
    if (form.limited && !(/^\d+$/.test(form.stock.trim()) && Number(form.stock) >= 1)) e.stock = "限量至少 1 份；不想卖了就关掉「上架」"
    if (form.sortOrder.trim() && !/^-?\d+$/.test(form.sortOrder.trim())) e.sortOrder = "填整数"
    return e
  }

  async function submit(ev: React.FormEvent) {
    ev.preventDefault()
    const e = validate()
    setErrors(e)
    const first = (Object.keys(FIELD_ID) as ErrorKey[]).find((k) => e[k])
    if (first) {
      document.getElementById(FIELD_ID[first])?.focus()
      return
    }
    const traffic = form.traffic.trim()
    const body = {
      name: form.name.trim(),
      description: form.description.trim(),
      type: form.kind,
      price_cents: cents ?? 0,
      currency: form.currency,
      stripe_price_id: form.priceId.trim(),
      traffic_limit: traffic ? Math.round(Number(traffic) * GiB) : 0,
      duration_days: Number(form.days.trim()),
      data_limit_reset_strategy: form.reset,
      user_group_ids: form.groups.map((g) => g.id).join(","),
      sort_order: Number(form.sortOrder.trim() || 0),
      enabled: form.enabled,
      stock_limit: form.limited ? Number(form.stock.trim()) : -1,
    }
    setSaving(true)
    try {
      if (plan) await api.put<Plan>(`/plans/${plan.id}`, body)
      else await api.post<Plan>("/plans", body)
      toast.success(plan ? "已保存" : `已创建「${body.name}」`)
      await onSaved()
    } catch (err) {
      if (!onAuthError(err)) toast.error(errorMessage(err, "保存失败"))
    } finally {
      setSaving(false)
    }
  }

  const err = (k: ErrorKey) =>
    errors[k] ? (
      <FieldError id={`${FIELD_ID[k]}-error`}>{errors[k]}</FieldError>
    ) : null
  const invalid = (k: ErrorKey) => ({
    "aria-invalid": !!errors[k] || undefined,
    "aria-describedby": errors[k] ? `${FIELD_ID[k]}-error` : undefined,
  })

  return (
    <form onSubmit={submit} noValidate aria-label="套餐设置" className="flex min-h-0 flex-1 flex-col">
      <div className="flex-1 overflow-y-auto p-4">
        <FieldGroup>
          {/* ── 基本 ── */}
          <FieldSet>
            <FieldLegend>基本信息</FieldLegend>
            <Field data-invalid={!!errors.name || undefined}>
              <FieldLabel htmlFor="plan-name">
                名称 <span className="text-destructive" aria-hidden>*</span>
              </FieldLabel>
              <Input id="plan-name" required autoComplete="off" value={form.name} onChange={(e) => set("name", e.target.value)} {...invalid("name")} />
              {err("name")}
            </Field>
            <Field>
              <FieldLabel htmlFor="plan-desc">介绍</FieldLabel>
              <Textarea id="plan-desc" rows={2} value={form.description} onChange={(e) => set("description", e.target.value)} />
              <FieldDescription>显示在商店的套餐卡片上。</FieldDescription>
            </Field>
          </FieldSet>

          <FieldSeparator />

          {/* ── 价格与付款 ── */}
          <FieldSet>
            <FieldLegend>价格与付款</FieldLegend>
            <FieldDescription>商店显示这里的售价，实际按 Stripe 价格扣款，两边要一致。</FieldDescription>
            <Field data-invalid={!!errors.priceId || undefined}>
              <FieldLabel htmlFor="plan-price-id">Stripe 价格</FieldLabel>
              {prices.status === "ready" ? (
                <Combobox
                  items={priceItems}
                  value={selectedPrice}
                  onValueChange={(p) => {
                    if (p) applyPrice(p as StripePrice)
                    else set("priceId", "")
                  }}
                  itemToStringLabel={(p: StripePrice) => priceLabel(p)}
                  itemToStringValue={(p: StripePrice) => p.id}
                  isItemEqualToValue={(a: StripePrice, b: StripePrice) => a.id === b.id}
                  autoHighlight
                >
                  <ComboboxInput id="plan-price-id" placeholder="搜索 Stripe 里的产品" showClear className="w-full" {...invalid("priceId")} />
                  <ComboboxContent>
                    <ComboboxEmpty>没有匹配的价格</ComboboxEmpty>
                    <ComboboxList>
                      {(p: StripePrice) => (
                        <ComboboxItem key={p.id} value={p}>
                          <Item size="xs" className="p-0">
                            <ItemContent>
                              <ItemTitle className="whitespace-nowrap">{p.product_name || p.nickname || p.id}</ItemTitle>
                              <ItemDescription>
                                {p.currency ? `${formatMoney(p.unit_amount, p.currency)} · ${p.recurring ? "订阅" : "一次性"} · ` : ""}
                                <span className="font-mono">{p.id}</span>
                              </ItemDescription>
                            </ItemContent>
                          </Item>
                        </ComboboxItem>
                      )}
                    </ComboboxList>
                  </ComboboxContent>
                </Combobox>
              ) : prices.status === "error" ? (
                <Input
                  id="plan-price-id"
                  className="font-mono"
                  placeholder="price_…"
                  autoComplete="off"
                  autoCapitalize="none"
                  spellCheck={false}
                  value={form.priceId}
                  onChange={(e) => set("priceId", e.target.value)}
                  {...invalid("priceId")}
                />
              ) : (
                <Skeleton className="h-8 w-full" />
              )}
              {prices.status === "ready" ? (
                <FieldDescription>
                  {listed ? (
                    <>
                      已选 <span className="font-mono">{listed.id}</span>
                    </>
                  ) : form.priceId.trim() ? (
                    "这个价格不在 Stripe 的有效价格里（可能已归档），用户下单会失败。"
                  ) : (
                    "不选的话商店会显示这个套餐，但下单会失败。"
                  )}
                </FieldDescription>
              ) : prices.status === "error" ? (
                <Callout
                  tone={prices.notConfigured ? "info" : "warning"}
                  action={
                    prices.notConfigured ? (
                      <Button type="button" size="sm" variant="outline" onClick={onGoShopSettings}>
                        去填写密钥
                      </Button>
                    ) : (
                      <Button type="button" size="sm" variant="outline" onClick={onLoadPrices}>
                        <RotateCwIcon data-icon="inline-start" />
                        重试
                      </Button>
                    )
                  }
                >
                  {prices.notConfigured ? "还没填 Stripe 密钥，读不到价格列表。可以先手动填价格 ID。" : `读不到 Stripe 价格：${prices.message}。可以手动填价格 ID。`}
                </Callout>
              ) : null}
              {err("priceId")}
            </Field>

            <div className="grid gap-4 sm:grid-cols-[1fr_7rem]">
              <Field data-invalid={!!errors.price || undefined}>
                <FieldLabel htmlFor="plan-price">
                  售价 <span className="text-destructive" aria-hidden>*</span>
                </FieldLabel>
                <InputGroup>
                  <InputGroupInput
                    id="plan-price"
                    inputMode="decimal"
                    required
                    autoComplete="off"
                    value={form.price}
                    onChange={(e) => set("price", e.target.value)}
                    {...invalid("price")}
                  />
                  <InputGroupAddon align="inline-end">{form.currency.toUpperCase()}</InputGroupAddon>
                </InputGroup>
                {err("price")}
              </Field>
              <Field>
                <FieldLabel htmlFor="plan-currency">货币</FieldLabel>
                <Select items={currencyItems} value={form.currency} onValueChange={(v) => v && set("currency", v as string)}>
                  <SelectTrigger id="plan-currency" className="w-full">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {currencyItems.map((i) => (
                      <SelectItem key={i.value} value={i.value}>
                        {i.label}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </Field>
            </div>

            <FieldSet>
              <FieldLegend variant="label">付款方式</FieldLegend>
              <RadioGroup value={form.kind} onValueChange={(v) => set("kind", v as PlanKind)} className="sm:grid-cols-2">
                <FieldLabel htmlFor="plan-kind-once">
                  <Field orientation="horizontal">
                    <FieldContent>
                      <FieldTitle>一次性</FieldTitle>
                      <FieldDescription>付一次，开通一期。</FieldDescription>
                    </FieldContent>
                    <RadioGroupItem value="one_time" id="plan-kind-once" />
                  </Field>
                </FieldLabel>
                <FieldLabel htmlFor="plan-kind-sub">
                  <Field orientation="horizontal">
                    <FieldContent>
                      <FieldTitle>订阅</FieldTitle>
                      <FieldDescription>Stripe 按周期自动扣款，每期续一次。</FieldDescription>
                    </FieldContent>
                    <RadioGroupItem value="subscription" id="plan-kind-sub" />
                  </Field>
                </FieldLabel>
              </RadioGroup>
            </FieldSet>

            {mismatch && listed ? (
              <Callout
                tone="warning"
                action={
                  <Button type="button" size="sm" variant="outline" onClick={() => applyPrice(listed)}>
                    按 Stripe 价格填写
                  </Button>
                }
              >
                和 Stripe 价格（{formatMoney(listed.unit_amount, listed.currency)} · {listed.recurring ? "订阅" : "一次性"}）不一致：用户看到的价格和实际扣款会不同，付款方式不一致时无法下单。
              </Callout>
            ) : null}
          </FieldSet>

          <FieldSeparator />

          {/* ── 内容 ── */}
          <FieldSet>
            <FieldLegend>用户得到什么</FieldLegend>
            <FieldDescription>一次买多份时，流量和时长按份数累加。</FieldDescription>
            <div className="grid gap-4 sm:grid-cols-2">
              <Field data-invalid={!!errors.traffic || undefined}>
                <FieldLabel htmlFor="plan-traffic">流量</FieldLabel>
                <InputGroup>
                  <InputGroupInput
                    id="plan-traffic"
                    inputMode="decimal"
                    autoComplete="off"
                    placeholder="不限"
                    value={form.traffic}
                    onChange={(e) => set("traffic", e.target.value)}
                    {...invalid("traffic")}
                  />
                  <InputGroupAddon align="inline-end">GB</InputGroupAddon>
                </InputGroup>
                <FieldDescription>留空或 0 表示不限。续费时没用完的会累加。</FieldDescription>
                {err("traffic")}
              </Field>
              <Field data-invalid={!!errors.days || undefined}>
                <FieldLabel htmlFor="plan-days">
                  时长 <span className="text-destructive" aria-hidden>*</span>
                </FieldLabel>
                <InputGroup>
                  <InputGroupInput
                    id="plan-days"
                    inputMode="numeric"
                    required
                    autoComplete="off"
                    value={form.days}
                    onChange={(e) => set("days", e.target.value)}
                    {...invalid("days")}
                  />
                  <InputGroupAddon align="inline-end">天</InputGroupAddon>
                </InputGroup>
                <FieldDescription>0 表示永久，买了以后不再到期。</FieldDescription>
                {err("days")}
              </Field>
            </div>
            <Field>
              <FieldLabel htmlFor="plan-reset">流量重置</FieldLabel>
              <Select items={RESET_ITEMS} value={form.reset} onValueChange={(v) => v && set("reset", v as string)}>
                <SelectTrigger id="plan-reset" className="w-full sm:w-48">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {RESET_ITEMS.map((i) => (
                    <SelectItem key={i.value} value={i.value}>
                      {i.label}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              <FieldDescription>从开通那天起，按周期把已用流量清零。</FieldDescription>
            </Field>
            <Field>
              <FieldLabel htmlFor="plan-groups">加入用户组</FieldLabel>
              <Combobox
                multiple
                autoHighlight
                items={groups}
                itemToStringLabel={(g: UserGroup) => g.name}
                itemToStringValue={(g: UserGroup) => g.id}
                isItemEqualToValue={(a: UserGroup, b: UserGroup) => a.id === b.id}
                value={form.groups}
                onValueChange={(v) => set("groups", v as UserGroup[])}
              >
                <ComboboxChips ref={groupsAnchor} className="w-full">
                  <ComboboxValue>
                    {(values: UserGroup[]) => (
                      <>
                        {values.map((g) => (
                          <ComboboxChip key={g.id}>{g.name}</ComboboxChip>
                        ))}
                        <ComboboxChipsInput id="plan-groups" placeholder={values.length ? "" : "选择用户组"} />
                      </>
                    )}
                  </ComboboxValue>
                </ComboboxChips>
                <ComboboxContent anchor={groupsAnchor}>
                  <ComboboxEmpty>没有匹配的用户组</ComboboxEmpty>
                  <ComboboxList>
                    {(g: UserGroup) => (
                      <ComboboxItem key={g.id} value={g}>
                        <span className="truncate">{g.name}</span>
                        {g.remark ? <span className="truncate text-muted-foreground">{g.remark}</span> : null}
                      </ComboboxItem>
                    )}
                  </ComboboxList>
                </ComboboxContent>
              </Combobox>
              <FieldDescription>
                {groups.length === 0 ? (
                  <>
                    还没有用户组，先去 <Link to="/panel/user-groups">用户组</Link> 建一个。
                  </>
                ) : form.groups.length === 0 ? (
                  "付款后用户加入这些组、拿到组里的线路。不选的话，新用户买完没有可用线路。"
                ) : (
                  "付款后用户加入这些组、拿到组里的线路。"
                )}
              </FieldDescription>
            </Field>
          </FieldSet>

          <FieldSeparator />

          {/* ── 库存与上架 ── */}
          <FieldSet>
            <FieldLegend>库存与上架</FieldLegend>
            <Field orientation="horizontal">
              <FieldContent>
                <FieldLabel htmlFor="plan-limited">限量出售</FieldLabel>
                <FieldDescription>{plan && plan.stock_sold > 0 ? `已售 ${plan.stock_sold} 份。` : ""}卖完后商店显示已售罄。</FieldDescription>
              </FieldContent>
              <Switch id="plan-limited" checked={form.limited} onCheckedChange={(v) => set("limited", v)} />
            </Field>
            {form.limited ? (
              <Field data-invalid={!!errors.stock || undefined}>
                <FieldLabel htmlFor="plan-stock">
                  限量 <span className="text-destructive" aria-hidden>*</span>
                </FieldLabel>
                <InputGroup className="sm:w-48">
                  <InputGroupInput
                    id="plan-stock"
                    inputMode="numeric"
                    required
                    autoComplete="off"
                    value={form.stock}
                    onChange={(e) => set("stock", e.target.value)}
                    {...invalid("stock")}
                  />
                  <InputGroupAddon align="inline-end">份</InputGroupAddon>
                </InputGroup>
                <FieldDescription>总共卖这么多份（含已售），剩余 = 限量 − 已售。</FieldDescription>
                {err("stock")}
              </Field>
            ) : null}
            <Field orientation="horizontal">
              <FieldContent>
                <FieldLabel htmlFor="plan-enabled">上架</FieldLabel>
                <FieldDescription>关掉后商店不显示，已买的用户不受影响。</FieldDescription>
              </FieldContent>
              <Switch id="plan-enabled" checked={form.enabled} onCheckedChange={(v) => set("enabled", v)} />
            </Field>
            <Field data-invalid={!!errors.sortOrder || undefined}>
              <FieldLabel htmlFor="plan-sort">排序</FieldLabel>
              <Input
                id="plan-sort"
                inputMode="numeric"
                autoComplete="off"
                className="sm:w-48"
                value={form.sortOrder}
                onChange={(e) => set("sortOrder", e.target.value)}
                {...invalid("sortOrder")}
              />
              <FieldDescription>数字小的排在商店前面。</FieldDescription>
              {err("sortOrder")}
            </Field>
          </FieldSet>
        </FieldGroup>
      </div>
      <SheetFooter className="flex-row justify-end border-t">
        <Button type="submit" disabled={saving}>
          {saving ? <Spinner data-icon="inline-start" /> : null}
          {plan ? "保存" : "创建套餐"}
        </Button>
      </SheetFooter>
    </form>
  )
}

function minorHint(currency: string): string {
  const d = minorDigits(currency)
  return d > 0 ? `填数字，最多 ${d} 位小数，如 8 或 8.50` : "填整数"
}
