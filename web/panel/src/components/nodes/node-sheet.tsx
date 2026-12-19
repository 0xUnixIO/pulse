import * as React from "react"
import { ChevronRightIcon } from "lucide-react"
import { toast } from "sonner"

import { DatePicker, EXPIRY_PRESETS } from "@/components/date-picker"
import { Button } from "@/components/ui/button"
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible"
import { Field, FieldDescription, FieldError, FieldGroup, FieldLabel, FieldLegend, FieldSet } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { InputGroup, InputGroupAddon, InputGroupInput } from "@/components/ui/input-group"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Sheet, SheetContent, SheetDescription, SheetFooter, SheetHeader, SheetTitle } from "@/components/ui/sheet"
import { Spinner } from "@/components/ui/spinner"
import { Textarea } from "@/components/ui/textarea"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import type { Node } from "@/lib/types"

const CURRENCIES = ["USD", "EUR", "CNY", "HKD", "JPY", "GBP", "TWD"]
const PERIODS: { label: string; value: string }[] = [
  { label: "月付", value: "1" },
  { label: "季付", value: "3" },
  { label: "半年付", value: "6" },
  { label: "年付", value: "12" },
]

/** 新建/编辑节点的抽屉。state 为 null 时关闭；node 为 null 表示新建。 */
export function NodeSheet({
  state,
  onOpenChange,
  onSaved,
}: {
  state: { node: Node | null } | null
  onOpenChange: (open: boolean) => void
  onSaved: (node: Node, created: boolean) => unknown
}) {
  const node = state?.node ?? null
  return (
    <Sheet open={!!state} onOpenChange={onOpenChange}>
      <SheetContent className="gap-0 data-[side=right]:w-full data-[side=right]:sm:max-w-xl">
        <SheetHeader className="border-b">
          <SheetTitle>{node ? `编辑「${node.name}」` : "添加节点"}</SheetTitle>
          <SheetDescription>
            {node ? "改动保存后会自动下发给节点。" : "保存后会给出一条安装命令，在机器上运行即可接入。"}
          </SheetDescription>
        </SheetHeader>
        {state ? <NodeForm key={node?.id ?? "new"} node={node} onSaved={onSaved} /> : null}
      </SheetContent>
    </Sheet>
  )
}

type Values = {
  name: string
  address: string
  remark: string
  expireAt: string | null
  price: string
  currency: string
  period: string
  panelUrl: string
  httpsPort: string
  panelDomain: string
  extraProxies: string
  acmeEmail: string
}
type Key = keyof Values

/** 和后端 valid_address 一致：域名或 IP（IPv6 可带方括号），不带协议、端口、路径。 */
function validAddress(s: string) {
  const host = s.startsWith("[") && s.endsWith("]") ? s.slice(1, -1) : s
  if (!host) return true
  if (host.includes(":")) return /^[0-9a-f:.]+$/i.test(host) && host.split(":").length > 2
  return host.split(".").every((l) => l.length > 0 && l.length <= 63 && /^[a-z0-9-]+$/i.test(l))
}

function validate(v: Values): Partial<Record<Key, string>> {
  const e: Partial<Record<Key, string>> = {}
  if (!v.name.trim()) e.name = "请填写名称"
  if (!validAddress(v.address.trim())) e.address = "只填域名或 IP，不带 http://、端口和路径"
  const price = v.price.trim()
  if (price && (!/^\d+(\.\d{1,2})?$/.test(price) || Number(price) > 1_000_000)) e.price = "填金额，最多两位小数"
  const url = v.panelUrl.trim()
  if (url && !/^https?:\/\/\S+$/i.test(url)) e.panelUrl = "填完整网址，以 https:// 开头"
  const port = v.httpsPort.trim()
  if (port && !(/^\d+$/.test(port) && Number(port) >= 1 && Number(port) <= 65535)) e.httpsPort = "端口是 1–65535 的整数"
  const email = v.acmeEmail.trim()
  if (email && !/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(email)) e.acmeEmail = "邮箱格式不对"
  return e
}

const ORDER: Key[] = ["name", "address", "price", "panelUrl", "httpsPort", "panelDomain", "extraProxies", "acmeEmail"]
const ADVANCED: Key[] = ["httpsPort", "panelDomain", "extraProxies", "acmeEmail"]

function NodeForm({ node, onSaved }: { node: Node | null; onSaved: (node: Node, created: boolean) => unknown }) {
  const onAuthError = useAuthErrorHandler()
  const [v, setV] = React.useState<Values>(() => ({
    name: node?.name ?? "",
    address: node?.address ?? "",
    remark: node?.remark ?? "",
    expireAt: node?.expire_at ?? null,
    price: node?.price_cents != null ? (node.price_cents / 100).toFixed(2) : "",
    currency: node?.price_currency || "USD",
    period: String(node?.price_period_months || 1),
    panelUrl: node?.panel_url ?? "",
    httpsPort: node?.https_port ? String(node.https_port) : "",
    panelDomain: node?.panel_domain ?? "",
    extraProxies: node?.extra_proxies ?? "",
    acmeEmail: node?.acme_email ?? "",
  }))
  const [errors, setErrors] = React.useState<Partial<Record<Key, string>>>({})
  const [saving, setSaving] = React.useState(false)
  const [advanced, setAdvanced] = React.useState(() => ADVANCED.some((k) => !!v[k]))
  const refs = React.useRef<Partial<Record<Key, HTMLInputElement | HTMLTextAreaElement | null>>>({})

  const currencies = CURRENCIES.includes(v.currency) ? CURRENCIES : [...CURRENCIES, v.currency]
  const periods = PERIODS.some((p) => p.value === v.period) ? PERIODS : [...PERIODS, { label: `${v.period} 个月`, value: v.period }]

  function set<K extends Key>(k: K, value: Values[K]) {
    setV((s) => ({ ...s, [k]: value }))
    if (errors[k]) setErrors((e) => ({ ...e, [k]: undefined }))
  }

  /** 文本输入的公共属性：值、改动、出错标记、错误说明的关联。 */
  function bind(k: Key) {
    const err = errors[k]
    return {
      id: `node-${k}`,
      name: k,
      value: v[k] as string,
      ref: (el: HTMLInputElement | HTMLTextAreaElement | null) => {
        refs.current[k] = el
      },
      "aria-invalid": err ? true : undefined,
      "aria-describedby": err ? `node-${k}-error` : undefined,
      onChange: (e: React.ChangeEvent<HTMLInputElement | HTMLTextAreaElement>) => set(k, e.target.value),
    }
  }
  const errorOf = (k: Key) => (errors[k] ? <FieldError id={`node-${k}-error`}>{errors[k]}</FieldError> : null)
  const ident = { autoComplete: "off", spellCheck: false, autoCapitalize: "none" } as const

  async function submit(e: React.FormEvent) {
    e.preventDefault()
    const errs = validate(v)
    setErrors(errs)
    const first = ORDER.find((k) => errs[k])
    if (first) {
      if (ADVANCED.includes(first) && !advanced) {
        setAdvanced(true)
        requestAnimationFrame(() => refs.current[first]?.focus())
      } else refs.current[first]?.focus()
      return
    }
    setSaving(true)
    try {
      const price = v.price.trim()
      const body = {
        name: v.name.trim(),
        address: v.address.trim(),
        remark: v.remark.trim(),
        expire_at: v.expireAt,
        price_cents: price ? Math.round(Number(price) * 100) : null,
        price_currency: v.currency,
        price_period_months: Number(v.period),
        panel_url: v.panelUrl.trim(),
        https_port: v.httpsPort.trim() ? Number(v.httpsPort.trim()) : 0,
        panel_domain: v.panelDomain.trim(),
        extra_proxies: v.extraProxies.trim(),
        acme_email: v.acmeEmail.trim(),
      }
      const saved = node ? await api.put<Node>(`/nodes/${node.id}`, body) : await api.post<Node>("/nodes", body)
      toast.success(node ? "已保存" : `已添加「${saved.name}」`)
      await onSaved(saved, !node)
    } catch (err) {
      if (!onAuthError(err)) toast.error(err instanceof Error ? err.message : "保存失败")
    } finally {
      setSaving(false)
    }
  }

  return (
    <form onSubmit={submit} className="flex min-h-0 flex-1 flex-col" aria-label="节点设置" noValidate>
      <div className="flex-1 overflow-y-auto p-4">
        <FieldGroup>
          <FieldSet>
            <FieldLegend className="sr-only">基本信息</FieldLegend>
            <FieldGroup>
              <Field data-invalid={!!errors.name || undefined}>
                <FieldLabel htmlFor="node-name">
                  名称 <span className="text-destructive" aria-hidden>*</span>
                </FieldLabel>
                <Input {...bind("name")} required autoComplete="off" placeholder="DMIT-洛杉矶" />
                {errorOf("name")}
              </Field>
              <Field data-invalid={!!errors.address || undefined}>
                <FieldLabel htmlFor="node-address">公网地址</FieldLabel>
                <Input {...bind("address")} {...ident} className="font-mono" placeholder="203.0.113.10 或 node.example.com" />
                <FieldDescription>订阅和中转都连这个地址。留空时，节点第一次连上面板会自动填入它的 IP。</FieldDescription>
                {errorOf("address")}
              </Field>
              <Field>
                <FieldLabel htmlFor="node-remark">备注</FieldLabel>
                <Input {...bind("remark")} placeholder="CN2 GIA · 2C4G" />
              </Field>
            </FieldGroup>
          </FieldSet>

          <FieldSet>
            <FieldLegend>机器账单</FieldLegend>
            <FieldGroup>
              <Field>
                <FieldLabel htmlFor="node-expireAt">到期日</FieldLabel>
                <DatePicker
                  id="node-expireAt"
                  value={v.expireAt}
                  onChange={(d) => set("expireAt", d)}
                  emptyLabel="未设置"
                  presets={EXPIRY_PRESETS}
                />
                <FieldDescription>仪表盘会在到期前 14 天提醒续费。</FieldDescription>
              </Field>
              <Field data-invalid={!!errors.price || undefined}>
                <FieldLabel htmlFor="node-price">价格</FieldLabel>
                <div className="flex gap-2">
                  <Input {...bind("price")} inputMode="decimal" autoComplete="off" className="min-w-0 flex-1" placeholder="9.90" />
                  <Select
                    items={currencies.map((c) => ({ label: c, value: c }))}
                    value={v.currency}
                    onValueChange={(c) => c && set("currency", c as string)}
                  >
                    <SelectTrigger aria-label="币种" className="w-24">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {currencies.map((c) => (
                        <SelectItem key={c} value={c}>
                          {c}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                  <Select items={periods} value={v.period} onValueChange={(p) => p && set("period", p as string)}>
                    <SelectTrigger aria-label="付款周期" className="w-24">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {periods.map((p) => (
                        <SelectItem key={p.value} value={p.value}>
                          {p.label}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </div>
                <FieldDescription>不填表示没记录。</FieldDescription>
                {errorOf("price")}
              </Field>
              <Field data-invalid={!!errors.panelUrl || undefined}>
                <FieldLabel htmlFor="node-panelUrl">服务商控制台</FieldLabel>
                <Input {...bind("panelUrl")} {...ident} type="url" inputMode="url" placeholder="https://www.dmit.io/clientarea" />
                <FieldDescription>续费、重装系统的地方，列表里会给出链接。</FieldDescription>
                {errorOf("panelUrl")}
              </Field>
            </FieldGroup>
          </FieldSet>

          <Collapsible open={advanced} onOpenChange={setAdvanced}>
            <CollapsibleTrigger
              render={<Button type="button" variant="ghost" className="-ml-2.5 data-[panel-open]:[&_svg]:rotate-90" />}
            >
              <ChevronRightIcon data-icon="inline-start" className="transition-transform" />
              入口端口与反向代理
            </CollapsibleTrigger>
            <CollapsibleContent className="pt-4">
              <FieldGroup>
                <Field data-invalid={!!errors.httpsPort || undefined}>
                  <FieldLabel htmlFor="node-httpsPort">TLS 入口端口</FieldLabel>
                  <InputGroup>
                    <InputGroupInput {...bind("httpsPort")} {...ident} inputMode="numeric" placeholder="443" />
                    <InputGroupAddon align="inline-end">端口</InputGroupAddon>
                  </InputGroup>
                  <FieldDescription>AnyTLS 线路和面板域名都从这个端口进。留空为 443。</FieldDescription>
                  {errorOf("httpsPort")}
                </Field>
                <Field>
                  <FieldLabel htmlFor="node-panelDomain">面板域名</FieldLabel>
                  <Textarea {...bind("panelDomain")} {...ident} rows={2} className="font-mono" placeholder="panel.example.com" />
                  <FieldDescription>经这台节点转给面板的域名，多个用逗号或换行分开。域名要解析到这台机器，证书由面板自动申请。</FieldDescription>
                </Field>
                <Field>
                  <FieldLabel htmlFor="node-extraProxies">其他反向代理</FieldLabel>
                  <Textarea {...bind("extraProxies")} {...ident} rows={3} className="font-mono" placeholder="sub.example.com 127.0.0.1:2211" />
                  <FieldDescription>每行一条「域名 主机:端口」，节点终止 TLS 后转给这个 HTTP 服务；# 开头的行忽略。</FieldDescription>
                </Field>
                <Field data-invalid={!!errors.acmeEmail || undefined}>
                  <FieldLabel htmlFor="node-acmeEmail">证书联系邮箱</FieldLabel>
                  <Input {...bind("acmeEmail")} {...ident} type="email" inputMode="email" placeholder="ops@example.com" />
                  <FieldDescription>申请证书时登记的邮箱。全局只用一个：取第一个填了邮箱的节点。</FieldDescription>
                  {errorOf("acmeEmail")}
                </Field>
              </FieldGroup>
            </CollapsibleContent>
          </Collapsible>
        </FieldGroup>
      </div>
      <SheetFooter className="flex-row justify-end border-t">
        <Button type="submit" disabled={saving}>
          {saving ? <Spinner data-icon="inline-start" /> : null}
          {node ? "保存" : "添加并生成安装命令"}
        </Button>
      </SheetFooter>
    </form>
  )
}
