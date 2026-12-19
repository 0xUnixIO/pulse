import * as React from "react"
import { GlobeIcon, LinkIcon, MoreHorizontalIcon, PlusIcon, RefreshCwIcon, SearchIcon, ServerIcon } from "lucide-react"
import { toast } from "sonner"

import { TableFrame, Toolbar } from "@/components/page"
import { StatusBadge } from "@/components/status-badge"
import { Button } from "@/components/ui/button"
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog"
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu"
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty"
import { Field, FieldDescription, FieldGroup, FieldLabel } from "@/components/ui/field"
import { InputGroup, InputGroupAddon, InputGroupInput } from "@/components/ui/input-group"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Spinner } from "@/components/ui/spinner"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import { formatDateTime, formatRelative } from "@/lib/format"

import { type CfDomain, type DomainCheck, type NodeDomain, type NodeLite, buildChecker, errorText, useDialogState } from "./shared"

const ALL = "all"
const UNASSIGNED = "none"

export function NodeDomainsPanel({
  zones,
  domains,
  nodes,
  zoneFilter,
  onZoneFilter,
  onSync,
  onAddDomain,
  onOpenZone,
  onReload,
}: {
  zones: CfDomain[]
  domains: NodeDomain[]
  nodes: NodeLite[]
  zoneFilter: string
  onZoneFilter: (id: string) => void
  /** 从 Cloudflare 拉取这些域名的记录（带确认框）。 */
  onSync: (scope: CfDomain[]) => void
  onAddDomain: () => void
  onOpenZone: (z: CfDomain) => void
  onReload: () => Promise<void>
}) {
  const [query, setQuery] = React.useState("")
  const [nodeFilter, setNodeFilter] = React.useState(ALL)
  const [onlyAttention, setOnlyAttention] = React.useState(false)
  const assign = useDialogState<NodeDomain>()

  const check = React.useMemo(() => buildChecker(nodes, domains), [nodes, domains])
  const nodeById = React.useMemo(() => new Map(nodes.map((n) => [n.id, n])), [nodes])
  const zoneById = new Map(zones.map((z) => [z.id, z]))
  const zone = zoneById.get(zoneFilter)
  const rows = domains.map((d) => ({ d, c: check(d), node: d.node_id ? nodeById.get(d.node_id) : undefined }))
  const attention = rows.filter((r) => r.c.attention).length

  const q = query.trim().toLowerCase()
  const shown = rows.filter(
    ({ d, c, node }) =>
      (!zone || d.cf_domain_id === zone.id) &&
      (nodeFilter === ALL || (nodeFilter === UNASSIGNED ? !d.node_id : d.node_id === nodeFilter)) &&
      (!onlyAttention || c.attention) &&
      (!q || [d.fqdn, d.content, node?.name ?? ""].some((s) => s.toLowerCase().includes(q)))
  )
  const filtering = !!zone || nodeFilter !== ALL || onlyAttention || !!q

  const zoneItems = [{ label: "全部域名", value: ALL }, ...zones.map((z) => ({ label: z.zone_name, value: z.id }))]
  const nodeItems = [{ label: "全部节点", value: ALL }, { label: "未分配", value: UNASSIGNED }, ...nodes.map((n) => ({ label: n.name, value: n.id }))]
  const statusItems = [
    { label: "全部状态", value: ALL },
    { label: `需处理 ${attention}`, value: "attention" },
  ]

  function clearFilters() {
    setQuery("")
    setNodeFilter(ALL)
    setOnlyAttention(false)
    onZoneFilter(ALL)
  }

  const syncButton = (
    <Button variant="outline" onClick={() => onSync(zone ? [zone] : zones)}>
      <RefreshCwIcon data-icon="inline-start" />
      从 Cloudflare 同步
    </Button>
  )

  if (zones.length === 0) {
    return (
      <Empty className="border">
        <EmptyHeader>
          <EmptyMedia variant="icon">
            <ServerIcon />
          </EmptyMedia>
          <EmptyTitle>还没有节点域名</EmptyTitle>
          <EmptyDescription>先添加 Cloudflare 域名，解析到节点的 A、AAAA、CNAME 记录会自动列在这里，入站选接入域名时就能用。</EmptyDescription>
        </EmptyHeader>
        <EmptyContent>
          <Button onClick={onAddDomain}>
            <PlusIcon data-icon="inline-start" />
            添加域名
          </Button>
        </EmptyContent>
      </Empty>
    )
  }

  if (domains.length === 0) {
    return (
      <Empty className="border">
        <EmptyHeader>
          <EmptyMedia variant="icon">
            <ServerIcon />
          </EmptyMedia>
          <EmptyTitle>还没有节点域名</EmptyTitle>
          <EmptyDescription>从 Cloudflare 读取 A、AAAA、CNAME 记录，按 IP 自动对应到节点。不会改动 Cloudflare 上的记录。</EmptyDescription>
        </EmptyHeader>
        <EmptyContent>{syncButton}</EmptyContent>
      </Empty>
    )
  }

  return (
    <div className="flex flex-col gap-4">
      <p className="text-sm text-muted-foreground">
        入站选接入域名时，只列出分配给该节点的域名。在本页改解析会自动更新这里；在 Cloudflare 控制台改过记录后，点「从 Cloudflare 同步」。
      </p>
      <div className="flex flex-wrap items-center gap-2">
        <Toolbar className="min-w-0 flex-1">
          <InputGroup className="w-full sm:w-60">
            <InputGroupAddon>
              <SearchIcon />
            </InputGroupAddon>
            <InputGroupInput
              type="search"
              placeholder="搜索域名、IP 或节点"
              aria-label="搜索节点域名"
              autoComplete="off"
              spellCheck={false}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
          </InputGroup>
          {zones.length > 1 ? (
            <FilterSelect label="按域名筛选" items={zoneItems} value={zone ? zone.id : ALL} onChange={onZoneFilter} className="w-40" />
          ) : null}
          <FilterSelect label="按节点筛选" items={nodeItems} value={nodeFilter} onChange={setNodeFilter} className="w-36" />
          <FilterSelect
            label="按状态筛选"
            items={statusItems}
            value={onlyAttention ? "attention" : ALL}
            onChange={(v) => setOnlyAttention(v === "attention")}
            className="w-32"
          />
          <span className="text-sm text-muted-foreground" aria-live="polite">
            {filtering ? `${shown.length} / ${rows.length} 个` : `共 ${rows.length} 个`}
          </span>
        </Toolbar>
        {syncButton}
      </div>

      <TableFrame>
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>域名</TableHead>
              <TableHead className="hidden sm:table-cell">解析到</TableHead>
              <TableHead>节点</TableHead>
              <TableHead>核对</TableHead>
              <TableHead className="hidden lg:table-cell">同步于</TableHead>
              <TableHead className="w-12">
                <span className="sr-only">操作</span>
              </TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {shown.length === 0 ? (
              <TableRow>
                <TableCell colSpan={6} className="h-24 text-center text-muted-foreground">
                  没有符合条件的域名
                  <Button variant="link" className="h-auto px-1" onClick={clearFilters}>
                    清除筛选
                  </Button>
                </TableCell>
              </TableRow>
            ) : (
              shown.map(({ d, c, node }) => {
                const z = zoneById.get(d.cf_domain_id)
                return (
                  <TableRow key={d.id}>
                    <TableCell className="max-w-72">
                      <button
                        type="button"
                        title={d.fqdn}
                        className="block max-w-full truncate text-left font-medium underline-offset-4 hover:underline focus-visible:underline focus-visible:outline-none"
                        onClick={() => assign.show(d)}
                      >
                        {d.fqdn}
                      </button>
                      <div className="truncate text-xs text-muted-foreground">
                        {d.record_type}
                        {d.proxied ? " · 已代理" : ""}
                        <span className="font-mono sm:hidden"> · {d.content}</span>
                      </div>
                    </TableCell>
                    <TableCell className="hidden max-w-56 sm:table-cell">
                      <span className="block truncate font-mono text-xs" title={d.content}>
                        {d.content}
                      </span>
                    </TableCell>
                    <TableCell>
                      {node ? (
                        <span className={node.disabled ? "text-muted-foreground" : undefined}>
                          {node.name}
                          {node.disabled ? "（已停用）" : ""}
                        </span>
                      ) : (
                        <span className="text-muted-foreground">—</span>
                      )}
                    </TableCell>
                    <TableCell>
                      <StatusBadge tone={c.tone} title={c.detail}>
                        {c.text}
                      </StatusBadge>
                      {c.attention ? <div className="max-w-56 text-xs whitespace-normal text-muted-foreground">{c.detail}</div> : null}
                    </TableCell>
                    <TableCell className="hidden text-muted-foreground lg:table-cell" title={formatDateTime(d.synced_at)}>
                      {formatRelative(d.synced_at)}
                    </TableCell>
                    <TableCell>
                      <DropdownMenu>
                        <DropdownMenuTrigger render={<Button variant="ghost" size="icon-sm" aria-label={`${d.fqdn} 的更多操作`} />}>
                          <MoreHorizontalIcon />
                        </DropdownMenuTrigger>
                        <DropdownMenuContent align="end" className="w-44">
                          <DropdownMenuItem onClick={() => assign.show(d)}>
                            <LinkIcon />
                            分配节点
                          </DropdownMenuItem>
                          <DropdownMenuItem disabled={!z} onClick={() => z && onOpenZone(z)}>
                            <GlobeIcon />
                            查看解析记录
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

      <Dialog open={assign.open} onOpenChange={(o) => !o && assign.close()}>
        <DialogContent className="sm:max-w-md">
          {assign.value ? (
            <AssignForm key={assign.key} domain={assign.value} check={check(assign.value)} nodes={nodes} onClose={assign.close} onDone={onReload} />
          ) : null}
        </DialogContent>
      </Dialog>
    </div>
  )
}

function FilterSelect({
  label,
  items,
  value,
  onChange,
  className,
}: {
  label: string
  items: { label: string; value: string }[]
  value: string
  onChange: (v: string) => void
  className?: string
}) {
  return (
    <Select items={items} value={value} onValueChange={(v) => onChange(v ?? ALL)}>
      <SelectTrigger aria-label={label} className={className}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {items.map((i) => (
          <SelectItem key={i.value} value={i.value}>
            {i.label}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  )
}

function AssignForm({
  domain: d,
  check,
  nodes,
  onClose,
  onDone,
}: {
  domain: NodeDomain
  check: DomainCheck
  nodes: NodeLite[]
  onClose: () => void
  onDone: () => Promise<void>
}) {
  const onAuthError = useAuthErrorHandler()
  const [nodeId, setNodeId] = React.useState(d.node_id || check.suggest?.id || UNASSIGNED)
  const [saving, setSaving] = React.useState(false)
  const items = [
    { label: "不分配", value: UNASSIGNED },
    ...nodes.map((n) => ({ label: n.disabled ? `${n.name}（已停用）` : n.name, value: n.id, address: n.address })),
  ]

  async function submit(e: React.FormEvent) {
    e.preventDefault()
    setSaving(true)
    const target = nodeId === UNASSIGNED ? "" : nodeId
    try {
      await api.put<NodeDomain>(`/node-domains/${d.id}`, { node_id: target })
      const name = nodes.find((n) => n.id === target)?.name
      toast.success(name ? `已把 ${d.fqdn} 分配给「${name}」` : `已取消 ${d.fqdn} 的分配`)
      onClose()
      await onDone()
    } catch (err) {
      if (!onAuthError(err)) toast.error(errorText(err, "保存失败"))
    } finally {
      setSaving(false)
    }
  }

  return (
    <form onSubmit={submit} noValidate className="grid gap-4" aria-label="分配节点">
      <DialogHeader>
        <DialogTitle>分配节点</DialogTitle>
        <DialogDescription className="break-all">
          <span className="font-mono">{d.fqdn}</span>（{d.record_type} → <span className="font-mono">{d.content}</span>）。入站选接入域名时，它会出现在所选节点下。
        </DialogDescription>
      </DialogHeader>
      <FieldGroup>
        <Field>
          <FieldLabel htmlFor="assign-node">节点</FieldLabel>
          <Select items={items} value={nodeId} onValueChange={(v) => setNodeId(v ?? UNASSIGNED)}>
            <SelectTrigger id="assign-node" className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {items.map((i) => (
                <SelectItem key={i.value} value={i.value}>
                  {i.label}
                  {"address" in i && i.address ? <span className="ml-auto pl-3 font-mono text-xs text-muted-foreground">{i.address}</span> : null}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <FieldDescription>
            {check.detail}。以后从 Cloudflare 同步时，解析到某个节点 IP 的记录会自动改分配给那个节点。
          </FieldDescription>
        </Field>
      </FieldGroup>
      <DialogFooter>
        <Button type="submit" disabled={saving}>
          {saving ? <Spinner data-icon="inline-start" /> : null}
          保存
        </Button>
      </DialogFooter>
    </form>
  )
}
