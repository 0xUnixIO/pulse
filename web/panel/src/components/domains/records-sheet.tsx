import * as React from "react"
import { ChevronDownIcon, CopyIcon, MoreHorizontalIcon, PencilIcon, PlusIcon, RotateCwIcon, SearchIcon, ServerIcon, Trash2Icon } from "lucide-react"
import { toast } from "sonner"

import { useConfirm } from "@/components/confirm"
import { LoadError } from "@/components/load-error"
import { TableFrame, Toolbar } from "@/components/page"
import { StatusBadge } from "@/components/status-badge"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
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
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty"
import { Field, FieldContent, FieldDescription, FieldError, FieldGroup, FieldLabel } from "@/components/ui/field"
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput, InputGroupText } from "@/components/ui/input-group"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from "@/components/ui/sheet"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import { copyText } from "@/lib/clipboard"

import {
  type CfDomain,
  type DnsRecord,
  type NodeLite,
  TTL_OPTIONS,
  canProxy,
  cfErrorText,
  errorText,
  fullName,
  isIPv4,
  isIPv6,
  shortName,
  ttlLabel,
  useDialogState,
} from "./shared"

/** 面板里能新建、编辑的记录类型。其他类型（MX、SRV、CAA…）字段不全，只能看和删，编辑请去 Cloudflare 控制台。 */
const FORM_TYPES = ["A", "AAAA", "CNAME", "TXT"]
const TYPE_ORDER = ["A", "AAAA", "CNAME", "TXT"]

function sortRecords(list: DnsRecord[]) {
  const rank = (t: string) => (TYPE_ORDER.includes(t) ? TYPE_ORDER.indexOf(t) : TYPE_ORDER.length)
  return [...list].sort((a, b) => a.name.localeCompare(b.name) || rank(a.type) - rank(b.type) || a.type.localeCompare(b.type))
}

export function RecordsSheet({
  domain,
  open,
  session,
  nodes,
  onOpenChange,
  onChanged,
  onReplaceToken,
}: {
  domain: CfDomain | undefined
  open: boolean
  session: number
  nodes: NodeLite[]
  onOpenChange: (open: boolean) => void
  /** 记录改了：节点域名可能跟着变，页面要重新加载。 */
  onChanged: () => void
  onReplaceToken: (d: CfDomain) => void
}) {
  return (
    <Sheet open={open} onOpenChange={onOpenChange}>
      <SheetContent className="gap-0 data-[side=right]:w-full data-[side=right]:sm:max-w-3xl">
        {domain ? <RecordsPanel key={session} domain={domain} nodes={nodes} onChanged={onChanged} onReplaceToken={onReplaceToken} /> : null}
      </SheetContent>
    </Sheet>
  )
}

function RecordsPanel({
  domain,
  nodes,
  onChanged,
  onReplaceToken,
}: {
  domain: CfDomain
  nodes: NodeLite[]
  onChanged: () => void
  onReplaceToken: (d: CfDomain) => void
}) {
  const onAuthError = useAuthErrorHandler()
  const confirm = useConfirm()
  const [records, setRecords] = React.useState<DnsRecord[] | null>(null)
  const [error, setError] = React.useState<string | null>(null)
  const [loading, setLoading] = React.useState(true)
  const [query, setQuery] = React.useState("")
  const [type, setType] = React.useState("all")
  const editor = useDialogState<DnsRecord | null>()
  const rootRef = React.useRef<HTMLDivElement>(null)
  const loaded = React.useRef(false)
  const zone = domain.zone_name

  const load = React.useCallback(async () => {
    setLoading(true)
    try {
      const r = await api.get<{ records: DnsRecord[] | null }>(`/cf-domains/${domain.id}/records`)
      setRecords(sortRecords(r.records ?? []))
      setError(null)
      loaded.current = true
    } catch (e) {
      if (onAuthError(e)) return
      const msg = cfErrorText(errorText(e, "读取失败"))
      // 已经有列表时刷新失败，保留旧列表，只提示
      if (loaded.current) toast.error(msg)
      else setError(msg)
    } finally {
      setLoading(false)
    }
  }, [domain.id, onAuthError])

  React.useEffect(() => {
    load()
  }, [load])

  const types = records ? [...new Set(records.map((r) => r.type))].sort((a, b) => TYPE_ORDER.indexOf(a) - TYPE_ORDER.indexOf(b)) : []
  const typeItems = [{ label: "全部类型", value: "all" }, ...types.map((t) => ({ label: t, value: t }))]
  const q = query.trim().toLowerCase()
  const shown = (records ?? []).filter(
    (r) => (type === "all" || r.type === type) && (!q || [r.name, r.content, r.comment ?? ""].some((s) => s.toLowerCase().includes(q)))
  )

  async function copyName(r: DnsRecord) {
    try {
      await copyText(r.name, rootRef.current)
      toast.success(`已复制 ${r.name}`)
    } catch {
      toast.error("复制失败，请手动选择复制")
    }
  }

  function remove(r: DnsRecord) {
    const short = shortName(r.name, zone)
    confirm({
      title: `删除解析记录「${short}」？`,
      description: (
        <>
          <span className="font-mono break-all">
            {r.type} {r.name} → {r.content}
          </span>{" "}
          会立即从 Cloudflare 删除，正在用这个域名的客户端会解析失败。
          {canProxy(r.type) ? "节点域名里的同名条目也会移除（同名下还有别的 A/AAAA/CNAME 记录时保留）。" : null}
        </>
      ),
      confirmText: "删除记录",
      destructive: true,
      onConfirm: async () => {
        try {
          await api.del(`/cf-domains/${domain.id}/records/${r.id}`)
        } catch (e) {
          if (onAuthError(e)) return
          throw new Error(cfErrorText(errorText(e, "删除失败")))
        }
        toast.success(`已删除 ${r.name}`)
        await load()
        onChanged()
      },
    })
  }

  return (
    <div ref={rootRef} className="flex min-h-0 flex-1 flex-col">
      <SheetHeader className="border-b">
        <SheetTitle className="pr-8 break-all">{zone}</SheetTitle>
        <SheetDescription>直接读写 Cloudflare 上的解析记录。A、AAAA、CNAME 记录改了会同步到节点域名。</SheetDescription>
      </SheetHeader>

      <div className="flex flex-wrap items-center gap-2 border-b p-4">
        <Toolbar className="min-w-0 flex-1">
          <InputGroup className="w-full sm:w-56">
            <InputGroupAddon>
              <SearchIcon />
            </InputGroupAddon>
            <InputGroupInput
              type="search"
              placeholder="搜索名称或内容"
              aria-label="搜索解析记录"
              autoComplete="off"
              spellCheck={false}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
          </InputGroup>
          <Select items={typeItems} value={type} onValueChange={(v) => setType(v ?? "all")}>
            <SelectTrigger aria-label="按类型筛选" className="w-28">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {typeItems.map((i) => (
                <SelectItem key={i.value} value={i.value}>
                  {i.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Toolbar>
        <Button variant="outline" size="icon" aria-label="刷新解析记录" title="刷新" disabled={loading} onClick={load}>
          {loading && records ? <Spinner /> : <RotateCwIcon />}
        </Button>
        <Button onClick={() => editor.show(null)}>
          <PlusIcon data-icon="inline-start" />
          添加记录
        </Button>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto p-4">
        {error && records === null ? (
          <div className="flex flex-col gap-3">
            <LoadError title="读不到 Cloudflare 上的记录" message={error} onRetry={load} />
            <p className="text-center text-sm text-muted-foreground">
              令牌失效或权限不够？
              <Button variant="link" className="h-auto px-1" onClick={() => onReplaceToken(domain)}>
                更换令牌
              </Button>
            </p>
          </div>
        ) : records === null ? (
          <div className="flex flex-col gap-3" aria-busy>
            {Array.from({ length: 5 }, (_, i) => (
              <Skeleton key={i} className="h-8 w-full" />
            ))}
          </div>
        ) : records.length === 0 ? (
          <Empty className="border">
            <EmptyHeader>
              <EmptyMedia variant="icon">
                <ServerIcon />
              </EmptyMedia>
              <EmptyTitle>还没有解析记录</EmptyTitle>
              <EmptyDescription>给节点加一条 A 记录，客户端就能用域名连接它。</EmptyDescription>
            </EmptyHeader>
            <EmptyContent>
              <Button onClick={() => editor.show(null)}>
                <PlusIcon data-icon="inline-start" />
                添加记录
              </Button>
            </EmptyContent>
          </Empty>
        ) : (
          <div className="flex flex-col gap-2">
            <TableFrame>
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead className="w-20">类型</TableHead>
                    <TableHead>名称</TableHead>
                    <TableHead>内容</TableHead>
                    <TableHead className="hidden sm:table-cell">代理</TableHead>
                    <TableHead className="hidden text-right md:table-cell">TTL</TableHead>
                    <TableHead className="w-12">
                      <span className="sr-only">操作</span>
                    </TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {shown.length === 0 ? (
                    <TableRow>
                      <TableCell colSpan={6} className="h-20 text-center text-muted-foreground">
                        没有符合条件的记录
                      </TableCell>
                    </TableRow>
                  ) : (
                    shown.map((r) => {
                      const short = shortName(r.name, zone)
                      const editable = FORM_TYPES.includes(r.type)
                      return (
                        <TableRow key={r.id}>
                          <TableCell>
                            <Badge variant="outline" className="font-mono">
                              {r.type}
                            </Badge>
                          </TableCell>
                          <TableCell className="max-w-48">
                            {editable ? (
                              <button
                                type="button"
                                title={r.name}
                                className="block max-w-full truncate text-left font-medium underline-offset-4 hover:underline focus-visible:underline focus-visible:outline-none"
                                onClick={() => editor.show(r)}
                              >
                                {short}
                              </button>
                            ) : (
                              <span className="block truncate font-medium" title={r.name}>
                                {short}
                              </span>
                            )}
                            {r.comment ? (
                              <div className="truncate text-xs text-muted-foreground" title={r.comment}>
                                {r.comment}
                              </div>
                            ) : null}
                          </TableCell>
                          <TableCell className="max-w-64">
                            <span className="block truncate font-mono text-xs" title={r.content}>
                              {r.content}
                            </span>
                          </TableCell>
                          <TableCell className="hidden sm:table-cell">
                            {canProxy(r.type) ? (
                              <StatusBadge tone={r.proxied ? "info" : "muted"}>{r.proxied ? "已代理" : "仅 DNS"}</StatusBadge>
                            ) : (
                              <span className="text-muted-foreground">—</span>
                            )}
                          </TableCell>
                          <TableCell className="hidden text-right tabular-nums md:table-cell">{ttlLabel(r.ttl)}</TableCell>
                          <TableCell>
                            <DropdownMenu>
                              <DropdownMenuTrigger render={<Button variant="ghost" size="icon-sm" aria-label={`${short} 的更多操作`} />}>
                                <MoreHorizontalIcon />
                              </DropdownMenuTrigger>
                              <DropdownMenuContent align="end" className="w-44">
                                <DropdownMenuItem disabled={!editable} onClick={() => editor.show(r)}>
                                  <PencilIcon />
                                  {editable ? "编辑" : `${r.type} 记录请在 Cloudflare 编辑`}
                                </DropdownMenuItem>
                                <DropdownMenuItem onClick={() => copyName(r)}>
                                  <CopyIcon />
                                  复制完整域名
                                </DropdownMenuItem>
                                <DropdownMenuSeparator />
                                <DropdownMenuItem variant="destructive" onClick={() => remove(r)}>
                                  <Trash2Icon />
                                  删除
                                </DropdownMenuItem>
                              </DropdownMenuContent>
                            </DropdownMenu>
                          </TableCell>
                        </TableRow>
                      )
                    })
                  )}
                </TableBody>
              </Table>
            </TableFrame>
            <p className="text-xs text-muted-foreground" aria-live="polite">
              {shown.length === records.length ? `共 ${records.length} 条` : `显示 ${shown.length} / ${records.length} 条`}
            </p>
          </div>
        )}
      </div>

      <Dialog open={editor.open} onOpenChange={(o) => !o && editor.close()}>
        <DialogContent className="sm:max-w-md">
          {editor.value !== undefined ? (
            <RecordForm
              key={editor.key}
              record={editor.value}
              domain={domain}
              nodes={nodes}
              onClose={editor.close}
              onSaved={async () => {
                await load()
                onChanged()
              }}
            />
          ) : null}
        </DialogContent>
      </Dialog>
    </div>
  )
}

// ─── 新建 / 编辑一条记录 ─────────────────────────────────────────────────

const CONTENT_FIELD: Record<string, { label: string; placeholder: string; empty: string }> = {
  A: { label: "IPv4 地址", placeholder: "203.0.113.10", empty: "请填写 IPv4 地址" },
  AAAA: { label: "IPv6 地址", placeholder: "2001:db8::1", empty: "请填写 IPv6 地址" },
  CNAME: { label: "目标域名", placeholder: "target.example.com", empty: "请填写目标域名" },
}
const OTHER_CONTENT = { label: "内容", placeholder: "", empty: "请填写内容" }

function RecordForm({
  record,
  domain,
  nodes,
  onClose,
  onSaved,
}: {
  record: DnsRecord | null
  domain: CfDomain
  nodes: NodeLite[]
  onClose: () => void
  onSaved: () => Promise<void>
}) {
  const onAuthError = useAuthErrorHandler()
  const zone = domain.zone_name
  const [type, setType] = React.useState(record?.type ?? "A")
  const [name, setName] = React.useState(record ? shortName(record.name, zone) : "")
  const [content, setContent] = React.useState(record?.content ?? "")
  const [ttl, setTtl] = React.useState(record?.ttl && record.ttl > 1 ? record.ttl : 1)
  const [proxied, setProxied] = React.useState(record?.proxied ?? false)
  const [errors, setErrors] = React.useState<{ name?: string; content?: string }>({})
  const [saving, setSaving] = React.useState(false)
  const nameRef = React.useRef<HTMLInputElement>(null)
  const contentRef = React.useRef<HTMLInputElement>(null)

  const typeItems = [...new Set([...FORM_TYPES, type])].map((t) => ({ label: t, value: t }))
  const ttlItems = [...new Set([...TTL_OPTIONS, ttl])].sort((a, b) => a - b).map((v) => ({ label: ttlLabel(v), value: String(v) }))
  const proxyable = canProxy(type)
  const useProxy = proxyable && proxied
  const field = CONTENT_FIELD[type] ?? OTHER_CONTENT
  const fillable =
    type === "A" || type === "AAAA"
      ? nodes
          .map((n) => ({ node: n, ip: n.address.trim().replace(/^\[|\]$/g, "") }))
          .filter(({ ip }) => (type === "A" ? isIPv4(ip) : isIPv6(ip)))
      : []

  function validate() {
    const errs: { name?: string; content?: string } = {}
    const n = name.trim()
    const c = content.trim()
    if (!n) errs.name = "请填写名称，根域名填 @"
    else if (/\s/.test(n)) errs.name = "名称里不能有空格"
    if (!c) errs.content = field.empty
    else if (type === "A" && !isIPv4(c)) errs.content = "不是有效的 IPv4 地址，例如 203.0.113.10"
    else if (type === "AAAA" && !isIPv6(c)) errs.content = "不是有效的 IPv6 地址，例如 2001:db8::1"
    else if (type === "CNAME" && (isIPv4(c) || isIPv6(c) || /\s/.test(c))) errs.content = "CNAME 要指向一个域名，不能填 IP"
    return errs
  }

  async function submit(e: React.FormEvent) {
    e.preventDefault()
    const errs = validate()
    setErrors(errs)
    if (errs.name) return nameRef.current?.focus()
    if (errs.content) return contentRef.current?.focus()
    setSaving(true)
    // 开代理时 Cloudflare 固定用自动 TTL
    const body = { type, name: fullName(name, zone), content: content.trim(), ttl: useProxy ? 1 : ttl, proxied: useProxy }
    try {
      if (record) await api.put<DnsRecord>(`/cf-domains/${domain.id}/records/${record.id}`, body)
      else await api.post<DnsRecord>(`/cf-domains/${domain.id}/records`, body)
      toast.success(record ? `已保存 ${body.name}` : `已添加 ${body.name}`)
      onClose()
      await onSaved()
    } catch (err) {
      if (!onAuthError(err)) toast.error(cfErrorText(errorText(err, "保存失败")))
    } finally {
      setSaving(false)
    }
  }

  return (
    <form onSubmit={submit} noValidate className="grid gap-4" aria-label={record ? "编辑解析记录" : "添加解析记录"}>
      <DialogHeader>
        <DialogTitle>{record ? "编辑解析记录" : "添加解析记录"}</DialogTitle>
        <DialogDescription className="break-all">保存后立即写到 Cloudflare 的 {zone}。</DialogDescription>
      </DialogHeader>
      <FieldGroup>
        <div className="grid grid-cols-2 gap-4">
          <Field>
            <FieldLabel htmlFor="record-type">类型</FieldLabel>
            <Select
              items={typeItems}
              value={type}
              onValueChange={(v) => {
                if (!v) return
                setType(v)
                setErrors((x) => ({ ...x, content: undefined }))
              }}
            >
              <SelectTrigger id="record-type" className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {typeItems.map((i) => (
                  <SelectItem key={i.value} value={i.value}>
                    {i.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
          <Field data-disabled={useProxy || undefined}>
            <FieldLabel htmlFor="record-ttl">TTL</FieldLabel>
            <Select items={ttlItems} value={String(useProxy ? 1 : ttl)} onValueChange={(v) => v && setTtl(Number(v))} disabled={useProxy}>
              <SelectTrigger id="record-ttl" className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {ttlItems.map((i) => (
                  <SelectItem key={i.value} value={i.value}>
                    {i.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
        </div>

        <Field data-invalid={!!errors.name || undefined}>
          <FieldLabel htmlFor="record-name">
            名称 <span className="text-destructive" aria-hidden>*</span>
          </FieldLabel>
          <InputGroup>
            <InputGroupInput
              ref={nameRef}
              id="record-name"
              name="name"
              required
              autoComplete="off"
              autoCapitalize="none"
              autoCorrect="off"
              spellCheck={false}
              placeholder="cdn-01"
              value={name}
              aria-invalid={!!errors.name || undefined}
              aria-describedby={errors.name ? "record-name-error" : "record-name-help"}
              onChange={(e) => {
                setName(e.target.value)
                if (errors.name) setErrors((x) => ({ ...x, name: undefined }))
              }}
            />
            <InputGroupAddon align="inline-end">
              <InputGroupText className="max-w-40 truncate">.{zone}</InputGroupText>
            </InputGroupAddon>
          </InputGroup>
          {errors.name ? (
            <FieldError id="record-name-error">{errors.name}</FieldError>
          ) : (
            <FieldDescription id="record-name-help">只填前缀，根域名填 @。</FieldDescription>
          )}
        </Field>

        <Field data-invalid={!!errors.content || undefined}>
          <FieldLabel htmlFor="record-content">
            {field.label} <span className="text-destructive" aria-hidden>*</span>
          </FieldLabel>
          <InputGroup>
            <InputGroupInput
              ref={contentRef}
              id="record-content"
              name="content"
              required
              autoComplete="off"
              autoCapitalize="none"
              autoCorrect="off"
              spellCheck={false}
              inputMode={type === "A" ? "decimal" : undefined}
              className={type === "TXT" ? undefined : "font-mono"}
              placeholder={field.placeholder}
              value={content}
              aria-invalid={!!errors.content || undefined}
              aria-describedby={errors.content ? "record-content-error" : undefined}
              onChange={(e) => {
                setContent(e.target.value)
                if (errors.content) setErrors((x) => ({ ...x, content: undefined }))
              }}
            />
            {fillable.length ? (
              <InputGroupAddon align="inline-end">
                <DropdownMenu>
                  <DropdownMenuTrigger render={<InputGroupButton size="xs" />}>
                    选节点
                    <ChevronDownIcon />
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="end" className="w-64">
                    <DropdownMenuGroup>
                      <DropdownMenuLabel>填入节点的地址</DropdownMenuLabel>
                      {fillable.map(({ node, ip }) => (
                        <DropdownMenuItem
                          key={node.id}
                          onClick={() => {
                            setContent(ip)
                            setErrors((x) => ({ ...x, content: undefined }))
                          }}
                        >
                          <span className="truncate">{node.name}</span>
                          <span className="ml-auto font-mono text-xs text-muted-foreground">{ip}</span>
                        </DropdownMenuItem>
                      ))}
                    </DropdownMenuGroup>
                  </DropdownMenuContent>
                </DropdownMenu>
              </InputGroupAddon>
            ) : null}
          </InputGroup>
          {errors.content ? <FieldError id="record-content-error">{errors.content}</FieldError> : null}
        </Field>

        {proxyable ? (
          <Field orientation="horizontal">
            <FieldContent>
              <FieldLabel htmlFor="record-proxied">经 Cloudflare 代理</FieldLabel>
              <FieldDescription>流量先到 Cloudflare 再转给源站（橙色云朵）。节点直连用的域名要关掉，否则代理协议连不上。</FieldDescription>
            </FieldContent>
            <Switch id="record-proxied" checked={proxied} onCheckedChange={setProxied} />
          </Field>
        ) : null}
      </FieldGroup>
      <DialogFooter>
        <Button type="submit" disabled={saving}>
          {saving ? <Spinner data-icon="inline-start" /> : null}
          {record ? "保存" : "添加记录"}
        </Button>
      </DialogFooter>
    </form>
  )
}
