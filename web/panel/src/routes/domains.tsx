import * as React from "react"
import { GlobeIcon, KeyRoundIcon, ListIcon, MoreHorizontalIcon, PlusIcon, RefreshCwIcon, Trash2Icon } from "lucide-react"
import { toast } from "sonner"

import { useConfirm } from "@/components/confirm"
import { CertTokenCard } from "@/components/domains/cert-token"
import { NodeDomainsPanel } from "@/components/domains/node-domains"
import { RecordsSheet } from "@/components/domains/records-sheet"
import { type CfDomain, type NodeDomain, type NodeLite, buildChecker, cfErrorText, errorText, useDialogState } from "@/components/domains/shared"
import { AddDomainDialog, ReplaceTokenDialog } from "@/components/domains/zone-dialogs"
import { LoadError } from "@/components/load-error"
import { Page, PageHeader, TableFrame } from "@/components/page"
import { Button } from "@/components/ui/button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"

type Data = { zones: CfDomain[]; domains: NodeDomain[]; nodes: NodeLite[] }
type Tab = "zones" | "nodes"

export default function DomainsPage() {
  const onAuthError = useAuthErrorHandler()
  const confirm = useConfirm()
  const [data, setData] = React.useState<Data | null>(null)
  const [loadError, setLoadError] = React.useState<string | null>(null)
  const [tab, setTab] = React.useState<Tab>("zones")
  const [zoneFilter, setZoneFilter] = React.useState("all")
  const [addOpen, setAddOpen] = React.useState(false)
  const [addSession, setAddSession] = React.useState(0)
  const records = useDialogState<CfDomain>()
  const replace = useDialogState<CfDomain>()

  const load = React.useCallback(async () => {
    try {
      const [z, d, n] = await Promise.all([
        api.get<{ domains: CfDomain[] | null }>("/cf-domains"),
        api.get<{ node_domains: NodeDomain[] | null }>("/node-domains"),
        api.get<{ nodes: NodeLite[] | null }>("/nodes"),
      ])
      setData({ zones: z.domains ?? [], domains: d.node_domains ?? [], nodes: n.nodes ?? [] })
      setLoadError(null)
    } catch (e) {
      if (!onAuthError(e)) setLoadError(errorText(e, "加载失败"))
    }
  }, [onAuthError])

  React.useEffect(() => {
    load()
  }, [load])

  function openAdd() {
    setAddSession((s) => s + 1)
    setAddOpen(true)
  }

  const counts = new Map<string, number>()
  for (const d of data?.domains ?? []) counts.set(d.cf_domain_id, (counts.get(d.cf_domain_id) ?? 0) + 1)
  const attention = React.useMemo(() => {
    if (!data) return 0
    const check = buildChecker(data.nodes, data.domains)
    return data.domains.filter((d) => check(d).attention).length
  }, [data])

  function showNodeDomains(z: CfDomain) {
    setZoneFilter(z.id)
    setTab("nodes")
  }

  function sync(scope: CfDomain[]) {
    if (!scope.length) return
    const one = scope.length === 1 ? scope[0] : null
    confirm({
      title: one ? `从 Cloudflare 同步「${one.zone_name}」的节点域名？` : `从 Cloudflare 同步全部 ${scope.length} 个域名的节点域名？`,
      description: (
        <>
          <span className="block">只读取 Cloudflare 上的 A、AAAA、CNAME 记录，不会改动 Cloudflare。</span>
          <span className="mt-2 block">新记录加进列表；Cloudflare 上已删掉的记录从列表移除。</span>
          <span className="mt-2 block">解析到某个节点 IP 的记录自动分配给那个节点（会覆盖手动分配），对不上的保留原来的分配。</span>
        </>
      ),
      confirmText: "开始同步",
      onConfirm: async () => {
        let total = 0
        const failed: string[] = []
        for (const z of scope) {
          try {
            total += (await api.post<{ synced: number }>("/node-domains/sync", { cf_domain_id: z.id })).synced
          } catch (e) {
            if (onAuthError(e)) return
            failed.push(`${z.zone_name}：${cfErrorText(errorText(e, "同步失败"))}`)
          }
        }
        await load()
        // 全部失败时保持对话框打开，方便重试；部分失败只提示
        if (failed.length === scope.length) throw new Error(failed.join("\n"))
        if (failed.length) toast.error(failed.join("\n"))
        toast.success(one ? `已同步「${one.zone_name}」，共 ${total} 个节点域名` : `已同步，共 ${total} 个节点域名`)
      },
    })
  }

  function remove(z: CfDomain) {
    const n = counts.get(z.id) ?? 0
    confirm({
      title: `删除域名「${z.zone_name}」？`,
      description: (
        <>
          <span className="block">只从面板移除，Cloudflare 上的解析记录不会删。之后：</span>
          <span className="mt-2 block">· 不能再在面板里改它的解析记录；</span>
          {n ? <span className="block">· 它的 {n} 个节点域名一起移除，入站选接入域名时不再出现（已经填好的入站地址不变）；</span> : null}
          <span className="block">· 这个域名下的证书续期改用「证书验证令牌」，没设置或它管不到这个域名时续期会失败。</span>
        </>
      ),
      confirmText: "删除域名",
      destructive: true,
      onConfirm: async () => {
        await api.del(`/cf-domains/${z.id}`)
        toast.success(`已删除「${z.zone_name}」`)
        if (zoneFilter === z.id) setZoneFilter("all")
        await load()
      },
    })
  }

  return (
    <Page>
      <PageHeader
        title="域名"
        description="管理 Cloudflare 上的域名解析，以及分配给各节点的接入域名。节点证书也用这里的令牌做 DNS 验证。"
        actions={
          <Button onClick={openAdd}>
            <PlusIcon data-icon="inline-start" />
            添加域名
          </Button>
        }
      />

      {loadError && data === null ? (
        <LoadError message={loadError} onRetry={load} />
      ) : data === null ? (
        <div className="flex flex-col gap-4">
          <Skeleton className="h-8 w-56" />
          <TableFrame>
            <div className="flex flex-col gap-3 p-4">
              {Array.from({ length: 3 }, (_, i) => (
                <Skeleton key={i} className="h-8 w-full" />
              ))}
            </div>
          </TableFrame>
        </div>
      ) : (
        <Tabs value={tab} onValueChange={(v) => setTab(v as Tab)} className="gap-4">
          <TabsList>
            <TabsTrigger value="zones">Cloudflare 域名 {data.zones.length}</TabsTrigger>
            <TabsTrigger value="nodes">
              节点域名 {data.domains.length}
              {attention ? <span className="sr-only">，{attention} 个需处理</span> : null}
              {attention ? <span aria-hidden className="size-1.5 rounded-full bg-warning" /> : null}
            </TabsTrigger>
          </TabsList>

          <TabsContent value="zones" className="flex flex-col gap-4">
            {data.zones.length === 0 ? (
              <Empty className="border">
                <EmptyHeader>
                  <EmptyMedia variant="icon">
                    <GlobeIcon />
                  </EmptyMedia>
                  <EmptyTitle>还没有添加域名</EmptyTitle>
                  <EmptyDescription>填入 Cloudflare API 令牌，选择要管理的域名。之后可以在这里改解析记录，节点证书也会用它做 DNS 验证。</EmptyDescription>
                </EmptyHeader>
                <EmptyContent>
                  <Button onClick={openAdd}>
                    <PlusIcon data-icon="inline-start" />
                    添加域名
                  </Button>
                </EmptyContent>
              </Empty>
            ) : (
              <TableFrame>
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>域名</TableHead>
                      <TableHead className="hidden md:table-cell">令牌</TableHead>
                      <TableHead className="text-right">节点域名</TableHead>
                      <TableHead className="w-12">
                        <span className="sr-only">操作</span>
                      </TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {data.zones.map((z) => (
                      <TableRow key={z.id}>
                        <TableCell className="max-w-72">
                          <button
                            type="button"
                            className="block max-w-full truncate text-left font-medium underline-offset-4 hover:underline focus-visible:underline focus-visible:outline-none"
                            title={`管理 ${z.zone_name} 的解析记录`}
                            onClick={() => records.show(z)}
                          >
                            {z.zone_name}
                          </button>
                          {z.remark ? <div className="truncate text-sm text-muted-foreground">{z.remark}</div> : null}
                        </TableCell>
                        <TableCell className="hidden md:table-cell">
                          <code className="font-mono text-sm text-muted-foreground" title="令牌只显示首尾 4 位">
                            {z.cf_token}
                          </code>
                        </TableCell>
                        <TableCell className="text-right tabular-nums">
                          <button
                            type="button"
                            className="underline-offset-4 hover:underline"
                            aria-label={`查看 ${z.zone_name} 的 ${counts.get(z.id) ?? 0} 个节点域名`}
                            onClick={() => showNodeDomains(z)}
                          >
                            {counts.get(z.id) ?? 0} 个
                          </button>
                        </TableCell>
                        <TableCell>
                          <DropdownMenu>
                            <DropdownMenuTrigger render={<Button variant="ghost" size="icon-sm" aria-label={`${z.zone_name} 的更多操作`} />}>
                              <MoreHorizontalIcon />
                            </DropdownMenuTrigger>
                            <DropdownMenuContent align="end" className="w-44">
                              <DropdownMenuItem onClick={() => records.show(z)}>
                                <ListIcon />
                                管理解析记录
                              </DropdownMenuItem>
                              <DropdownMenuItem onClick={() => sync([z])}>
                                <RefreshCwIcon />
                                同步节点域名
                              </DropdownMenuItem>
                              <DropdownMenuItem onClick={() => replace.show(z)}>
                                <KeyRoundIcon />
                                更换令牌
                              </DropdownMenuItem>
                              <DropdownMenuSeparator />
                              <DropdownMenuItem variant="destructive" onClick={() => remove(z)}>
                                <Trash2Icon />
                                删除域名
                              </DropdownMenuItem>
                            </DropdownMenuContent>
                          </DropdownMenu>
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              </TableFrame>
            )}
            <CertTokenCard />
          </TabsContent>

          <TabsContent value="nodes">
            <NodeDomainsPanel
              zones={data.zones}
              domains={data.domains}
              nodes={data.nodes}
              zoneFilter={zoneFilter}
              onZoneFilter={setZoneFilter}
              onSync={sync}
              onAddDomain={openAdd}
              onOpenZone={records.show}
              onReload={load}
            />
          </TabsContent>
        </Tabs>
      )}

      <AddDomainDialog open={addOpen} session={addSession} existing={data?.zones ?? []} onOpenChange={setAddOpen} onDone={load} />
      <ReplaceTokenDialog
        domain={replace.value}
        open={replace.open}
        session={replace.key}
        onOpenChange={(o) => !o && replace.close()}
        onDone={load}
      />
      <RecordsSheet
        domain={records.value}
        open={records.open}
        session={records.key}
        nodes={data?.nodes ?? []}
        onOpenChange={(o) => !o && records.close()}
        onChanged={load}
        onReplaceToken={(z) => {
          records.close()
          replace.show(z)
        }}
      />
    </Page>
  )
}
