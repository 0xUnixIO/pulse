import * as React from "react"
import { Link } from "@tanstack/react-router"
import { ChevronRightIcon, GlobeIcon, LocateFixedIcon, MapPinPlusIcon, PlusIcon, TriangleAlertIcon, Trash2Icon } from "lucide-react"
import { toast } from "sonner"

import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible"
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { Field, FieldContent, FieldDescription, FieldError, FieldGroup, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput, InputGroupText } from "@/components/ui/input-group"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
import type { InboundProtocol } from "@/lib/types"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import type { CFDNSRecord, CFDomain, CFDomainsResponse, Host, Node, NodeDomain } from "@/lib/types"
import { cn } from "@/lib/utils"

import { isIp, subName } from "./model"

/** 表单里的一条接入地址；`id` 为空表示还没保存。 */
export type HostDraft = {
  key: string
  id?: string
  remark: string
  address: string
  port: string
  sni: string
  allow_insecure: boolean
  country: string
  region: string
  network: string
  entry: string
  tags: string
}

let seq = 0
const newKey = () => `host-${++seq}`

export function blankHost(address: string, port: number | ""): HostDraft {
  return {
    key: newKey(),
    remark: "",
    address,
    port: port ? String(port) : "",
    sni: "",
    allow_insecure: false,
    country: "",
    region: "",
    network: "",
    entry: "",
    tags: "",
  }
}

export function hostToDraft(h: Host): HostDraft {
  return {
    key: newKey(),
    id: h.id,
    remark: h.remark ?? "",
    address: h.address ?? "",
    port: h.port ? String(h.port) : "",
    sni: h.sni ?? "",
    allow_insecure: !!h.allow_insecure,
    country: h.country ?? "",
    region: h.region ?? "",
    network: h.network ?? "",
    entry: h.entry ?? "",
    tags: h.tags ?? "",
  }
}

export function hostBody(d: HostDraft, inboundId: string) {
  return {
    inbound_id: inboundId,
    remark: d.remark.trim(),
    address: d.address.trim(),
    port: Number(d.port),
    sni: d.sni.trim(),
    allow_insecure: d.allow_insecure,
    country: d.country.trim(),
    region: d.region.trim(),
    network: d.network.trim(),
    entry: d.entry.trim(),
    tags: d.tags.trim(),
  }
}

/** 和库里的版本比，有没有改动（比较的是会提交的内容）。 */
export function hostChanged(d: HostDraft, h: Host) {
  const a = hostBody(d, h.inbound_id)
  const b = hostBody(hostToDraft(h), h.inbound_id)
  return (Object.keys(a) as (keyof typeof a)[]).some((k) => a[k] !== b[k])
}

/** 校验一条接入地址，返回 字段 id → 错误。 */
export function validateHost(d: HostDraft): Record<string, string> {
  const e: Record<string, string> = {}
  if (!d.address.trim()) e[`${d.key}.address`] = "请填写地址"
  else if (/[\s/]/.test(d.address.trim())) e[`${d.key}.address`] = "只填域名或 IP，不要带协议、路径或空格"
  const p = Number(d.port)
  if (!d.port.trim()) e[`${d.key}.port`] = "请填写端口"
  else if (!Number.isInteger(p) || p < 1 || p > 65535) e[`${d.key}.port`] = "端口要在 1–65535 之间"
  return e
}

export const serverName = (d: Pick<HostDraft, "sni" | "address">) => (d.sni.trim() || d.address.trim()).replace(/\.$/, "").toLowerCase()

type Props = {
  hosts: HostDraft[]
  onChange: (hosts: HostDraft[]) => void
  errors: Record<string, string>
  onClearError: (key: string) => void
  protocol: InboundProtocol
  /** 新加一条时的默认端口。 */
  defaultPort: number | ""
  /** AnyTLS 客户端该连的端口（节点 TLS 入口）。 */
  entryPort: number
  rate: number
  tag: string
  /** 入站所在节点：地址默认值、新建 DNS 记录指向它。 */
  node: Node | undefined
  /** 出口节点（中转线路是落地）：按 IP 识别国家地区用它。 */
  exitNode: Node | undefined
  /** 本节点其它 AnyTLS 线路已经用了的域名 → 线路名。 */
  takenNames: Map<string, string>
  nodeDomains: NodeDomain[] | null
  onDomainCreated: (d: NodeDomain) => void
}

export function HostsEditor(props: Props) {
  const { hosts, onChange, protocol, defaultPort, node } = props

  function update(key: string, patch: Partial<HostDraft>) {
    onChange(hosts.map((h) => (h.key === key ? { ...h, ...patch } : h)))
    for (const k of Object.keys(patch)) props.onClearError(`${key}.${k}`)
  }

  function add() {
    const h = blankHost(hosts.length ? "" : (node?.address ?? ""), defaultPort)
    onChange([...hosts, h])
    // 等新卡片渲染出来再把焦点放进去
    requestAnimationFrame(() => document.getElementById(`${h.key}-address`)?.focus())
  }

  return (
    <div className="flex flex-col gap-3">
      {hosts.length === 0 ? (
        <div className="flex flex-col items-start gap-1 rounded-lg border border-dashed p-4 text-sm">
          <p className="font-medium">还没有接入地址</p>
          <p className="text-muted-foreground">没有接入地址的线路不会出现在用户的订阅里。</p>
        </div>
      ) : (
        <ul className="flex flex-col gap-3" aria-label="接入地址">
          {hosts.map((h, i) => (
            <HostCard
              key={h.key}
              host={h}
              index={i}
              {...props}
              onUpdate={(patch) => update(h.key, patch)}
              onRemove={() => onChange(hosts.filter((x) => x.key !== h.key))}
            />
          ))}
        </ul>
      )}
      <Button type="button" variant="outline" className="self-start" onClick={add}>
        <PlusIcon data-icon="inline-start" />
        添加接入地址
      </Button>
      {(protocol === "anytls" || protocol === "nyx") && hosts.length > 1 ? (
        <p className="text-xs text-muted-foreground">同一条线路的多个接入地址共用用户和限速，订阅里各显示一条。</p>
      ) : null}
    </div>
  )
}

function HostCard({
  host: h,
  index,
  errors,
  protocol,
  entryPort,
  rate,
  tag,
  node,
  exitNode,
  takenNames,
  nodeDomains,
  onDomainCreated,
  onUpdate,
  onRemove,
}: Props & { host: HostDraft; index: number; onUpdate: (patch: Partial<HostDraft>) => void; onRemove: () => void }) {
  const onAuthError = useAuthErrorHandler()
  const [dnsOpen, setDnsOpen] = React.useState(false)
  const [locating, setLocating] = React.useState(false)
  const anytls = protocol === "anytls" || protocol === "nyx"
  const preview = subName({ ...h, address: h.address.trim() || "（未填地址）" }, rate, tag)
  const addressError = errors[`${h.key}.address`]
  const portError = errors[`${h.key}.port`]
  const id = (f: string) => `${h.key}-${f}`

  const name = serverName(h)
  const domains = (nodeDomains ?? []).filter((d) => d.node_id === node?.id)
  const proxied = domains.find((d) => d.fqdn.toLowerCase() === name && d.proxied)
  const warnings: string[] = []
  if (anytls && h.address.trim()) {
    if (isIp(h.address.trim()) && !h.sni.trim()) warnings.push("AnyTLS 按域名分流：地址是 IP 时，SNI 要填一个解析到本节点的域名，否则节点认不出这条线路。")
    const other = takenNames.get(name)
    if (other) warnings.push(`域名 ${name} 已被本节点的「${other}」使用，节点只会认其中一条。`)
    if (proxied) warnings.push(`${proxied.fqdn} 开了 Cloudflare 代理，AnyTLS 连不上；请在域名页关掉代理。`)
    const p = Number(h.port)
    if (p && p !== entryPort) warnings.push(`节点的 TLS 入口是 ${entryPort} 端口；除非中间有端口转发，否则客户端连不上。`)
  }

  const naming = [h.country, h.region, h.network, h.entry, h.tags].filter((s) => s.trim())

  async function locate() {
    const target = exitNode?.address
    if (!target) return
    setLocating(true)
    try {
      const info = await api.get<{ country_code: string; country_name: string; region: string; city: string; asn_org: string }>(
        `/system/geoip/lookup?host=${encodeURIComponent(target)}`
      )
      onUpdate({
        country: (info.country_code || "").toUpperCase(),
        region: info.city || info.region || info.country_name || "",
        network: info.asn_org || "",
      })
      toast.success(`已按 ${exitNode?.name} 的地址填入`)
    } catch (e) {
      if (!onAuthError(e)) toast.error(e instanceof Error ? e.message : "查询失败")
    } finally {
      setLocating(false)
    }
  }

  return (
    <li className="rounded-lg border bg-card p-3" aria-label={`接入地址 ${index + 1}`}>
      <div className="flex items-start gap-2">
        <div className="min-w-0 flex-1">
          <p className="text-xs text-muted-foreground">订阅里显示为</p>
          <p className="truncate font-medium" title={preview}>
            {preview}
          </p>
        </div>
        <Button type="button" variant="ghost" size="icon-sm" aria-label={`移除接入地址 ${preview}`} title="移除" onClick={onRemove}>
          <Trash2Icon />
        </Button>
      </div>

      <FieldGroup className="mt-3 gap-4">
        <Field>
          <FieldLabel htmlFor={id("remark")}>订阅名</FieldLabel>
          <Input
            id={id("remark")}
            value={h.remark}
            autoComplete="off"
            placeholder={naming.length ? `留空则用：${naming.join(" ")}` : "如：US 洛杉矶 三网"}
            onChange={(e) => onUpdate({ remark: e.target.value })}
          />
          {rate !== 1 ? <FieldDescription>倍率会自动加在名字后面，不用自己写。</FieldDescription> : null}
        </Field>

        <div className="grid gap-4 sm:grid-cols-[minmax(0,1fr)_7rem]">
          <Field data-invalid={!!addressError || undefined}>
            <FieldLabel htmlFor={id("address")}>
              地址 <span className="text-destructive" aria-hidden>*</span>
            </FieldLabel>
            <InputGroup>
              <InputGroupInput
                id={id("address")}
                required
                value={h.address}
                autoComplete="off"
                spellCheck={false}
                autoCapitalize="none"
                placeholder={anytls ? "解析到本节点的域名" : "域名或 IP"}
                aria-invalid={!!addressError || undefined}
                aria-describedby={addressError ? id("address-error") : undefined}
                onChange={(e) => onUpdate({ address: e.target.value })}
              />
              <InputGroupAddon align="inline-end">
                <DropdownMenu>
                  <DropdownMenuTrigger render={<InputGroupButton size="icon-xs" aria-label="选择解析到本节点的域名" title="选择域名" />}>
                    <GlobeIcon />
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="end" className="w-72">
                    <DropdownMenuGroup>
                      <DropdownMenuLabel>解析到 {node?.name ?? "本节点"} 的域名</DropdownMenuLabel>
                      {nodeDomains === null ? (
                        <DropdownMenuItem disabled>加载中…</DropdownMenuItem>
                      ) : domains.length === 0 ? (
                        <DropdownMenuItem disabled>还没有，可以新建一条</DropdownMenuItem>
                      ) : (
                        domains.map((d) => (
                          <DropdownMenuItem key={d.id} onClick={() => onUpdate({ address: d.fqdn, sni: "" })}>
                            <span className="min-w-0 flex-1 truncate font-mono text-xs">{d.fqdn}</span>
                            {d.proxied ? <Badge variant="outline">CF 代理</Badge> : null}
                          </DropdownMenuItem>
                        ))
                      )}
                    </DropdownMenuGroup>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem onClick={() => setDnsOpen(true)}>
                      <MapPinPlusIcon />
                      新建 DNS 记录…
                    </DropdownMenuItem>
                  </DropdownMenuContent>
                </DropdownMenu>
              </InputGroupAddon>
            </InputGroup>
            {addressError ? <FieldError id={id("address-error")}>{addressError}</FieldError> : null}
          </Field>
          <Field data-invalid={!!portError || undefined}>
            <FieldLabel htmlFor={id("port")}>
              端口 <span className="text-destructive" aria-hidden>*</span>
            </FieldLabel>
            <Input
              id={id("port")}
              required
              inputMode="numeric"
              autoComplete="off"
              value={h.port}
              aria-invalid={!!portError || undefined}
              aria-describedby={portError ? id("port-error") : undefined}
              onChange={(e) => onUpdate({ port: e.target.value.trim() })}
            />
            {portError ? <FieldError id={id("port-error")}>{portError}</FieldError> : null}
          </Field>
        </div>

        {anytls ? (
          <Field>
            <FieldLabel htmlFor={id("sni")}>SNI</FieldLabel>
            <Input
              id={id("sni")}
              value={h.sni}
              autoComplete="off"
              spellCheck={false}
              autoCapitalize="none"
              placeholder={h.address.trim() && !isIp(h.address.trim()) ? `留空则用 ${h.address.trim()}` : "解析到本节点的域名"}
              onChange={(e) => onUpdate({ sni: e.target.value })}
            />
            <FieldDescription>地址就是本线路的域名时留空；经端口转发或用 IP 连接时，填节点上这条线路的域名。</FieldDescription>
          </Field>
        ) : null}

        {warnings.length ? (
          <ul className="flex flex-col gap-1.5 text-sm">
            {warnings.map((w) => (
              <li key={w} className="flex gap-1.5 text-warning">
                <TriangleAlertIcon className="mt-0.5 size-4 shrink-0" aria-hidden />
                <span>{w}</span>
              </li>
            ))}
          </ul>
        ) : null}

        <Collapsible defaultOpen={false}>
          <CollapsibleTrigger
            render={<Button type="button" variant="ghost" size="sm" className="group/naming -ml-2 max-w-full justify-start text-muted-foreground" />}
          >
            <ChevronRightIcon data-icon="inline-start" className="transition-transform group-data-panel-open/naming:rotate-90" />
            <span className="truncate">
              命名与排序{naming.length ? `：${naming.join(" · ")}` : ""}
              {anytls && h.allow_insecure ? "；跳过证书校验" : ""}
            </span>
          </CollapsibleTrigger>
          <CollapsibleContent className="pt-3">
            <FieldGroup className="gap-4">
              <FieldDescription>
                订阅按 国家 → 地区 → 网络 → 入口 排序；订阅名留空时用这几项拼名字，重名的自动加编号。
              </FieldDescription>
              <div className="grid grid-cols-2 gap-3">
                <NamingInput id={id("country")} label="国家" placeholder="US" value={h.country} onChange={(v) => onUpdate({ country: v })} />
                <NamingInput id={id("region")} label="地区" placeholder="洛杉矶" value={h.region} onChange={(v) => onUpdate({ region: v })} />
                <NamingInput id={id("network")} label="网络" placeholder="三网优化" value={h.network} onChange={(v) => onUpdate({ network: v })} />
                <NamingInput id={id("entry")} label="入口" placeholder="上海" value={h.entry} onChange={(v) => onUpdate({ entry: v })} />
                <div className="col-span-2">
                  <NamingInput id={id("tags")} label="标签" placeholder="NF·GPT（多个用 · 分隔）" value={h.tags} onChange={(v) => onUpdate({ tags: v })} />
                </div>
              </div>
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="self-start"
                disabled={!exitNode?.address || locating}
                onClick={locate}
                title={exitNode?.address ? `查询 ${exitNode.address} 的归属地，填入国家、地区、网络` : "出口节点没有填公网地址"}
              >
                {locating ? <Spinner data-icon="inline-start" /> : <LocateFixedIcon data-icon="inline-start" />}
                按出口 IP 填入
              </Button>
              {anytls ? (
                <Field orientation="horizontal">
                  <Switch id={id("insecure")} checked={h.allow_insecure} onCheckedChange={(c) => onUpdate({ allow_insecure: !!c })} />
                  <FieldContent>
                    <FieldLabel htmlFor={id("insecure")}>跳过证书校验</FieldLabel>
                    <FieldDescription>证书由面板自动申请，一般不用开；开了客户端不再校验证书，不安全。</FieldDescription>
                  </FieldContent>
                </Field>
              ) : null}
            </FieldGroup>
          </CollapsibleContent>
        </Collapsible>
      </FieldGroup>

      <DnsRecordDialog
        open={dnsOpen}
        onOpenChange={setDnsOpen}
        node={node}
        hint={[h.country, h.region, h.network].filter((s) => s.trim())}
        comment={preview}
        onCreated={(rec) => {
          onUpdate({ address: rec.fqdn, sni: "" })
          onDomainCreated(rec)
        }}
      />
    </li>
  )
}

function NamingInput({ id, label, placeholder, value, onChange }: { id: string; label: string; placeholder: string; value: string; onChange: (v: string) => void }) {
  return (
    <Field>
      <FieldLabel htmlFor={id}>{label}</FieldLabel>
      <Input id={id} value={value} placeholder={placeholder} autoComplete="off" onChange={(e) => onChange(e.target.value)} />
    </Field>
  )
}

// ── 新建 DNS 记录 ───────────────────────────────────────────────

const slug = (s: string) =>
  s
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")

function suggestSub(hint: string[], node: Node | undefined) {
  const parts = hint.map(slug).filter(Boolean)
  if (!parts.length && node) parts.push(slug(node.name))
  const rand = Math.random().toString(16).slice(2, 6)
  return [...parts.slice(0, 3), rand].filter(Boolean).join("-")
}

/** 在 Cloudflare 上建一条指向本节点的记录（不开代理），建好填进地址。 */
function DnsRecordDialog({
  open,
  onOpenChange,
  node,
  hint,
  comment,
  onCreated,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  node: Node | undefined
  hint: string[]
  comment: string
  onCreated: (d: NodeDomain) => void
}) {
  const onAuthError = useAuthErrorHandler()
  const [zones, setZones] = React.useState<CFDomain[] | null>(null)
  const [zoneId, setZoneId] = React.useState<string | null>(null)
  const [sub, setSub] = React.useState("")
  const [subError, setSubError] = React.useState<string | null>(null)
  const [saving, setSaving] = React.useState(false)
  const subRef = React.useRef<HTMLInputElement>(null)

  const target = node?.address?.trim() ?? ""
  const type = !target ? "" : isIp(target) ? (target.includes(":") ? "AAAA" : "A") : "CNAME"

  React.useEffect(() => {
    if (!open) return
    setSub(suggestSub(hint, node))
    setSubError(null)
    let cancelled = false
    api
      .get<CFDomainsResponse>("/cf-domains")
      .then((r) => {
        if (cancelled) return
        setZones(r.domains)
        setZoneId((z) => z ?? r.domains[0]?.id ?? null)
      })
      .catch((e) => {
        if (cancelled || onAuthError(e)) return
        toast.error(e instanceof Error ? e.message : "加载域名失败")
        setZones([])
      })
    return () => {
      cancelled = true
    }
    // 只在打开时取一次建议值
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open])

  const zone = zones?.find((z) => z.id === zoneId)

  async function submit(e: React.FormEvent) {
    e.preventDefault()
    // 对话框渲染在入站表单里面：React 事件会沿组件树冒泡，不拦住会连带提交外层表单
    e.stopPropagation()
    const s = sub.trim().replace(/\.$/, "").toLowerCase()
    if (!s) {
      setSubError("请填写子域名")
      subRef.current?.focus()
      return
    }
    if (!/^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)*$/.test(s)) {
      setSubError("只能用小写字母、数字、- 和 .")
      subRef.current?.focus()
      return
    }
    if (!zone) return
    setSaving(true)
    try {
      const rec = await api.post<CFDNSRecord>(`/cf-domains/${zone.id}/records`, {
        type,
        name: `${s}.${zone.zone_name}`,
        content: target,
        ttl: 1,
        proxied: false,
        comment,
      })
      const fqdn = rec.name || `${s}.${zone.zone_name}`
      toast.success(`已创建 ${fqdn}`)
      onCreated({
        id: rec.id || fqdn,
        node_id: node?.id ?? "",
        cf_domain_id: zone.id,
        fqdn,
        record_type: type,
        content: target,
        proxied: false,
        synced_at: new Date().toISOString(),
      })
      onOpenChange(false)
    } catch (err) {
      if (!onAuthError(err)) toast.error(err instanceof Error ? err.message : "创建失败")
    } finally {
      setSaving(false)
    }
  }

  const zoneItems = (zones ?? []).map((z) => ({ label: z.zone_name, value: z.id }))

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md">
        <form onSubmit={submit} noValidate className="flex flex-col gap-4">
          <DialogHeader>
            <DialogTitle>新建 DNS 记录</DialogTitle>
            <DialogDescription>在 Cloudflare 上建一条指向 {node?.name ?? "本节点"} 的记录（不开代理），建好后填进地址。</DialogDescription>
          </DialogHeader>
          {!target ? (
            <p className="text-sm text-muted-foreground">这个节点没有填公网地址，先到节点设置里填上。</p>
          ) : zones === null ? (
            <div className="flex flex-col gap-3">
              <Skeleton className="h-8 w-full" />
              <Skeleton className="h-8 w-2/3" />
            </div>
          ) : zones.length === 0 ? (
            <p className="text-sm text-muted-foreground">
              还没有添加 Cloudflare 域名。先到
              <Link to="/panel/domains" className="mx-1 text-foreground underline underline-offset-4">
                域名
              </Link>
              页添加。
            </p>
          ) : (
            <FieldGroup className="gap-4">
              <Field data-invalid={!!subError || undefined}>
                <FieldLabel htmlFor="dns-sub">
                  子域名 <span className="text-destructive" aria-hidden>*</span>
                </FieldLabel>
                <InputGroup>
                  <InputGroupInput
                    ref={subRef}
                    id="dns-sub"
                    required
                    value={sub}
                    autoComplete="off"
                    spellCheck={false}
                    autoCapitalize="none"
                    aria-invalid={!!subError || undefined}
                    aria-describedby={subError ? "dns-sub-error" : undefined}
                    onChange={(e) => {
                      setSub(e.target.value)
                      if (subError) setSubError(null)
                    }}
                  />
                  {zones.length === 1 && zone ? (
                    <InputGroupAddon align="inline-end">
                      <InputGroupText className="font-mono">.{zone.zone_name}</InputGroupText>
                    </InputGroupAddon>
                  ) : null}
                </InputGroup>
                {subError ? <FieldError id="dns-sub-error">{subError}</FieldError> : null}
              </Field>
              {zones.length > 1 ? (
                <Field>
                  <FieldLabel htmlFor="dns-zone">主域名</FieldLabel>
                  <Select items={zoneItems} value={zoneId} onValueChange={(v) => setZoneId(v as string | null)}>
                    <SelectTrigger id="dns-zone" className="w-full">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {zoneItems.map((z) => (
                        <SelectItem key={z.value} value={z.value}>
                          {z.label}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </Field>
              ) : null}
              <p className="text-sm text-muted-foreground">
                {type} 记录 → <span className={cn("font-mono text-foreground")}>{target}</span>
              </p>
            </FieldGroup>
          )}
          <DialogFooter>
            <Button type="button" variant="outline" onClick={() => onOpenChange(false)}>
              取消
            </Button>
            <Button type="submit" disabled={saving || !zone || !target}>
              {saving ? <Spinner data-icon="inline-start" /> : null}
              创建并填入
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
