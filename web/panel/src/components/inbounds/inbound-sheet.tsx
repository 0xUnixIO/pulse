import * as React from "react"
import { DicesIcon, EyeIcon, EyeOffIcon, RefreshCwIcon, TriangleAlertIcon } from "lucide-react"
import { toast } from "sonner"

import { CopyButton } from "@/components/copy-button"
import { Button } from "@/components/ui/button"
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
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput, InputGroupText } from "@/components/ui/input-group"
import { Input } from "@/components/ui/input"
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Sheet, SheetContent, SheetDescription, SheetFooter, SheetHeader, SheetTitle } from "@/components/ui/sheet"
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
import { Textarea } from "@/components/ui/textarea"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import { protocolLabel } from "@/lib/lines"
import type { Host, Inbound, InboundProtocol, NodeDomain, NodeDomainsResponse, User, UsersResponse } from "@/lib/types"

import { AccessEditor } from "./access-editor"
import { blankHost, hostBody, hostChanged, HostsEditor, hostToDraft, serverName, validateHost, type HostDraft } from "./hosts-editor"
import {
  DEFAULT_SS_METHOD,
  entryPort,
  explainError,
  groupsWith,
  type InboundsData,
  mibToGb,
  newSsKey,
  randomPort,
  relayProblem,
  relayReceiver,
  relaysBrokenWithout,
  type Section,
  sectionId,
  SECTIONS,
  splitIds,
  SS_METHODS,
  ssKeyBytes,
  ssKeyLength,
} from "./model"

export type SheetState = { inbound: Inbound | null; nodeId?: string; section?: Section }

type Draft = {
  node_id: string
  protocol: InboundProtocol
  port: string
  method: string
  password: string
  relay: boolean
  relay_to: string
  rate: string
  speed: string
  burstOn: boolean
  burstGb: string
  burstMbps: string
  /** 外部转发出口，每行一个 IP 或网段 */
  forwarders: string
  /** Tsubasa 的伪装网站，空表示不伪装 */
  site: string
}

const PROTOCOLS: { value: InboundProtocol; title: string; description: string }[] = [
  { value: "anytls", title: "AnyTLS", description: "走节点的 TLS 入口，按域名分流，证书自动申请。可以做中转。" },
  { value: "nyx", title: "Nyx", description: "TLS 1.3 原生零冗余传输，绑定 TLS Exporter 抗重放与回落探测。" },
  { value: "shadowsocks", title: "Shadowsocks 2022", description: "单独监听一个端口。可以做落地，接收别的节点的中转。" },
  { value: "tsubasa", title: "Tsubasa", description: "单独监听 UDP 端口，GF(256) 自适应 FEC + HARQ 抗高丢包与乱序。" },
]

const METHOD_ITEMS = SS_METHODS.map((m) => ({ label: m, value: m }))

const sameSet = (a: string[], b: string[]) => a.length === b.length && new Set([...a, ...b]).size === a.length

const reducedMotion = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches

function initDraft(ib: Inbound | null, nodeId: string): Draft {
  if (!ib) {
    return {
      node_id: nodeId,
      protocol: "anytls",
      port: "",
      method: DEFAULT_SS_METHOD,
      password: "",
      relay: false,
      relay_to: "",
      rate: "1",
      speed: "",
      burstOn: false,
      burstGb: "",
      burstMbps: "",
      forwarders: "",
      site: "",
    }
  }
  return {
    node_id: ib.node_id,
    protocol: ib.protocol,
    port: ib.port > 0 ? String(ib.port) : "",
    method: ib.method || DEFAULT_SS_METHOD,
    password: ib.password ?? "",
    relay: !!ib.relay_to,
    relay_to: ib.relay_to ?? "",
    rate: String(ib.traffic_rate || 1),
    speed: ib.user_speed_mbps ? String(ib.user_speed_mbps) : "",
    burstOn: !!(ib.user_burst_mb && ib.user_burst_mbps),
    burstGb: ib.user_burst_mb ? String(mibToGb(ib.user_burst_mb)) : "",
    burstMbps: ib.user_burst_mbps ? String(ib.user_burst_mbps) : "",
    forwarders: (ib.forwarders ?? []).join("\n"),
    site: ib.site ?? "",
  }
}

/** 转发出口按空白或逗号分开，去掉空项。 */
const splitForwarders = (s: string) => s.split(/[\s,，]+/).filter(Boolean)

/** 新建和编辑入站共用的右侧抽屉。 */
export function InboundSheet({
  open,
  state,
  data,
  labelOf,
  onOpenChange,
  onClosed,
  onSaved,
}: {
  open: boolean
  state: SheetState | null
  data: InboundsData
  /** 入站 id → 订阅名。 */
  labelOf: (inboundId: string) => string
  onOpenChange: (open: boolean) => void
  /** 关闭动画结束：可以清掉 state 了。 */
  onClosed: () => void
  /** 保存过（`done` 为 false 表示部分没成功、抽屉保持打开）。 */
  onSaved: (done: boolean) => Promise<void>
}) {
  return (
    <Sheet open={open} onOpenChange={onOpenChange} onOpenChangeComplete={(o) => !o && onClosed()}>
      <SheetContent
        className="gap-0 data-[side=right]:w-full data-[side=right]:sm:max-w-xl"
        // 从"接入地址"、"可用用户"进来时，直接把焦点（和滚动位置）放到那一块
        initialFocus={() => (state?.section ? document.getElementById(sectionId(state.section)) : true)}
      >
        {state ? (
          <InboundForm
            key={state.inbound?.id ?? `new-${state.nodeId ?? ""}`}
            state={state}
            data={data}
            labelOf={labelOf}
            onCancel={() => onOpenChange(false)}
            onSaved={onSaved}
          />
        ) : null}
      </SheetContent>
    </Sheet>
  )
}

function InboundForm({
  state,
  data,
  labelOf,
  onCancel,
  onSaved,
}: {
  state: SheetState
  data: InboundsData
  labelOf: (inboundId: string) => string
  onCancel: () => void
  onSaved: (done: boolean) => Promise<void>
}) {
  const onAuthError = useAuthErrorHandler()
  const formRef = React.useRef<HTMLFormElement>(null)
  const nodesById = React.useMemo(() => new Map(data.nodes.map((n) => [n.id, n])), [data.nodes])

  // 新建成功后（哪怕后面的接入地址没存好）就当编辑处理，重试不会重复创建
  const [current, setCurrent] = React.useState<Inbound | null>(state.inbound)
  const [title] = React.useState(() => (state.inbound ? labelOf(state.inbound.id) : ""))
  const [d, setD] = React.useState<Draft>(() =>
    initDraft(state.inbound, state.nodeId ?? data.nodes.find((n) => !n.disabled)?.id ?? data.nodes[0]?.id ?? "")
  )
  const originalKey = state.inbound?.password ?? ""

  const baseHosts = React.useRef(new Map(data.hosts.filter((h) => h.inbound_id === state.inbound?.id).map((h) => [h.id, h])))
  const [hosts, setHosts] = React.useState<HostDraft[]>(() => {
    if (state.inbound) return [...baseHosts.current.values()].sort((a, b) => a.id.localeCompare(b.id)).map(hostToDraft)
    const n = nodesById.get(d.node_id)
    return [blankHost(n?.address ?? "", entryPort(n))]
  })

  const [groupIds, setGroupIds] = React.useState<string[]>(() => (state.inbound ? groupsWith(data.groups, state.inbound.id).map((g) => g.id) : []))
  const savedGroupIds = React.useRef(groupIds)
  const [users, setUsers] = React.useState<User[] | null>(null)
  const [usersError, setUsersError] = React.useState<string | null>(null)
  const [direct, setDirect] = React.useState<string[] | null>(state.inbound ? null : [])
  const savedDirect = React.useRef<string[]>([])
  // 现在通过用户组获得这条线路的用户（库里的实际授权）
  const [groupUsers, setGroupUsers] = React.useState<string[]>([])
  const [nodeDomains, setNodeDomains] = React.useState<NodeDomain[] | null>(null)

  const [errors, setErrors] = React.useState<Record<string, string>>({})
  const [saving, setSaving] = React.useState(false)
  const [showKey, setShowKey] = React.useState(false)
  const [keyRenewed, setKeyRenewed] = React.useState(false)

  // 用户列表和这条线路现有的授权：单独授权、来自用户组的授权分开给
  const loadUsers = React.useCallback(async () => {
    setUsersError(null)
    const id = state.inbound?.id
    try {
      const [u, a] = await Promise.all([
        api.get<UsersResponse>("/users"),
        id ? api.get<{ user_ids: string[]; group_user_ids?: string[] }>(`/inbounds/${id}/users`) : Promise.resolve(null),
      ])
      setUsers(u.users.filter((x) => !x.is_admin))
      if (a) {
        savedDirect.current = a.user_ids ?? []
        setDirect((cur) => cur ?? a.user_ids ?? [])
        setGroupUsers(a.group_user_ids ?? [])
      }
    } catch (e) {
      if (!onAuthError(e)) setUsersError(e instanceof Error ? e.message : "加载失败")
    }
  }, [state.inbound?.id, onAuthError])

  React.useEffect(() => {
    loadUsers()
  }, [loadUsers])

  React.useEffect(() => {
    let cancelled = false
    api
      .get<NodeDomainsResponse>("/node-domains")
      .then((r) => !cancelled && setNodeDomains(r.node_domains))
      .catch((e) => {
        // 只是给地址做候选，失败了不打扰
        if (!cancelled && !onAuthError(e)) setNodeDomains([])
      })
    return () => {
      cancelled = true
    }
  }, [onAuthError])

  // ── 派生数据 ──────────────────────────────────────────────────

  const node = nodesById.get(d.node_id)
  const ss = d.protocol === "shadowsocks"
  const tsubasa = d.protocol === "tsubasa"
  const hasPort = ss || tsubasa
  const canRelay = d.protocol === "anytls"
  const relaying = canRelay && d.relay && !!d.relay_to
  const others = data.inbounds.filter((i) => i.id !== current?.id)
  const sameNode = others.filter((i) => i.node_id === d.node_id)
  const usedPorts = new Set(sameNode.filter((i) => i.port > 0).map((i) => i.port))
  const landingFor = others.filter((i) => i.relay_to === d.node_id)
  const receiver = relayReceiver(
    [...others, ...(ss && Number(d.port) > 0 ? [{ id: current?.id ?? "draft", node_id: d.node_id, protocol: "shadowsocks", port: Number(d.port) } as Inbound] : [])],
    d.node_id
  )
  const exitNode = relaying ? nodesById.get(d.relay_to) : node
  const rate = Number(d.rate) > 0 ? Number(d.rate) : 1
  const tag = current?.tag ?? ""

  const relayItems = data.relayTargets.filter((t) => t.id !== d.node_id).map((t) => ({ label: t.name || t.id, value: t.id }))
  if (d.relay_to && !relayItems.some((i) => i.value === d.relay_to)) {
    relayItems.push({ label: `${nodesById.get(d.relay_to)?.name ?? "已删除的节点"}（不可用）`, value: d.relay_to })
  }
  const relayIssue = d.relay && d.relay_to ? relayProblem({ id: current?.id ?? "", node_id: d.node_id, relay_to: d.relay_to } as Inbound, data.nodes, data.inbounds) : null

  const takenNames = React.useMemo(() => {
    const tlsSet = new Set(sameNode.filter((i) => i.protocol === "anytls" || i.protocol === "nyx").map((i) => i.id))
    const m = new Map<string, string>()
    for (const h of data.hosts) if (tlsSet.has(h.inbound_id)) m.set(serverName({ sni: h.sni ?? "", address: h.address }), labelOf(h.inbound_id))
    return m
    // sameNode 每次渲染都是新数组，按它的来源算
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [data.hosts, data.inbounds, d.node_id, current?.id, labelOf])

  // 用户 id → 通过哪些组获得：按表单里勾选的组算（勾选马上能看到效果），
  // 再加上库里来自用户组、但不是因为刚取消的组而来的授权
  const viaGroup = React.useMemo(() => {
    const m = new Map<string, string[]>()
    for (const g of data.groups) {
      if (!groupIds.includes(g.id)) continue
      for (const uid of g.member_ids ?? []) m.set(uid, [...(m.get(uid) ?? []), g.name])
    }
    const dropped = new Set(
      data.groups.filter((g) => savedGroupIds.current.includes(g.id) && !groupIds.includes(g.id)).flatMap((g) => g.member_ids ?? [])
    )
    for (const uid of groupUsers) if (!m.has(uid) && !dropped.has(uid)) m.set(uid, [])
    return m
  }, [data.groups, groupIds, groupUsers])

  const nodeItems = data.nodes.map((n) => ({ label: n.disabled ? `${n.name}（已停用）` : n.name, value: n.id }))

  const nameOfTag = (t: string) => {
    const ib = data.inbounds.find((i) => i.tag === t)
    return ib ? labelOf(ib.id) : t
  }

  // ── 修改 ──────────────────────────────────────────────────────

  function clearError(key: string) {
    setErrors((e) => {
      if (!(key in e)) return e
      const next = { ...e }
      delete next[key]
      return next
    })
  }

  function patch(p: Partial<Draft>) {
    setD((x) => ({ ...x, ...p }))
    for (const k of Object.keys(p)) clearError(k)
  }

  /** 端口跟着入站走的接入地址：端口等于旧值（或还没填）的那些。 */
  function followPort(from: string, to: string) {
    setHosts((hs) => hs.map((h) => (h.port === from || h.port === "" ? { ...h, port: to } : h)))
  }

  function setNode(id: string) {
    const prev = node
    const next = nodesById.get(id)
    patch({ node_id: id, ...(d.relay_to === id ? { relay_to: "" } : {}) })
    // 新建时，还没改过的默认地址跟着节点换
    if (!current && prev && next) {
      setHosts((hs) =>
        hs.map((h) =>
          h.id
            ? h
            : {
                ...h,
                address: h.address === prev.address ? next.address : h.address,
                port: !hasPort && h.port === String(entryPort(prev)) ? String(entryPort(next)) : h.port,
              }
        )
      )
    }
  }

  function setProtocol(p: InboundProtocol) {
    if (p === d.protocol) return
    if (p === "shadowsocks" || p === "tsubasa") {
      const port = d.port || String(randomPort(usedPorts))
      const password = d.password || (p === "shadowsocks" ? newSsKey(d.method) : newSsKey("2022-blake3-aes-256-gcm"))
      patch({ protocol: p, port, password, relay: false })
      followPort(String(entryPort(node)), port)
    } else {
      patch({ protocol: p, ...(p === "nyx" ? { relay: false } : {}) })
      followPort(d.port, String(entryPort(node)))
    }
  }

  function setPort(v: string) {
    followPort(d.port, v)
    patch({ port: v })
  }

  function setMethod(m: string) {
    // 换了加密方式、旧密钥长度不对时换一把新的
    if (ssKeyLength(d.password) !== ssKeyBytes(m)) {
      patch({ method: m, password: newSsKey(m) })
      setKeyRenewed(true)
    } else {
      patch({ method: m })
    }
  }

  function jumpTo(s: Section) {
    const el = document.getElementById(sectionId(s))
    el?.scrollIntoView({ behavior: reducedMotion() ? "auto" : "smooth", block: "start" })
    el?.focus({ preventScroll: true })
  }

  // ── 校验、保存 ────────────────────────────────────────────────

  function validate(): Record<string, string> {
    const e: Record<string, string> = {}
    if (!d.node_id) e.node_id = "请选择节点"
    else if (current && current.node_id !== d.node_id) {
      const broken = relaysBrokenWithout(current, data.inbounds)
      if (broken.length)
        e.node_id = `${nodesById.get(current.node_id)?.name ?? "原节点"} 上要留一个 Shadowsocks 入站接收中转：${broken
          .map((b) => `「${labelOf(b.id)}」`)
          .join("、")}经它落地。先把这些线路改成直连或换个落地。`
    }
    if (hasPort) {
      const p = Number(d.port)
      if (!d.port.trim()) e.port = "请填写端口"
      else if (!Number.isInteger(p) || p < 1 || p > 65535) e.port = "端口要在 1–65535 之间"
      else {
        const clash = sameNode.find((i) => i.port === p)
        if (clash) e.port = `端口 ${p} 已被本节点的「${labelOf(clash.id)}」占用`
      }
      if (ss) {
        const len = ssKeyLength(d.password)
        if (!d.password.trim()) e.password = "请填写密钥，或点“重新生成”"
        else if (len === null) e.password = "密钥要是标准 base64，可以点“重新生成”"
        else if (len !== ssKeyBytes(d.method)) e.password = `${d.method} 要 ${ssKeyBytes(d.method)} 字节的密钥，现在是 ${len} 字节；点“重新生成”即可`
      } else if (!d.password.trim()) {
        e.password = "请填写共享密码，或点“重新生成”"
      }
    } else if (canRelay && d.relay) {
      if (!d.relay_to) e.relay_to = "请选择落地节点"
      else if (d.relay_to === d.node_id) e.relay_to = "不能中转到自己所在的节点"
    }
    const r = Number(d.rate)
    if (!d.rate.trim()) e.rate = "请填写倍率，不打折填 1"
    else if (!Number.isFinite(r) || r <= 0) e.rate = "倍率要大于 0"
    else if (r > 100) e.rate = "倍率最多 100"
    if (d.speed.trim()) {
      const s = Number(d.speed)
      if (!Number.isInteger(s) || s < 1 || s > 100000) e.speed = "填 1–100000 的整数，或留空不限"
    }
    if (d.burstOn) {
      const gb = Number(d.burstGb)
      const mb = Math.round(gb * 1024)
      if (!d.burstGb.trim()) e.burstGb = "请填写额度"
      else if (!Number.isFinite(gb) || mb < 1) e.burstGb = "额度要大于 0"
      else if (mb > 100_000_000) e.burstGb = "额度最多约 97000 GB"
      const s = Number(d.burstMbps)
      if (!d.burstMbps.trim()) e.burstMbps = "请填写用完后的限速"
      else if (!Number.isInteger(s) || s < 1 || s > 100000) e.burstMbps = "填 1–100000 的整数"
    }
    if (ss) {
      const list = splitForwarders(d.forwarders)
      const bad = list.find((x) => !/^[0-9a-fA-F:.]+(\/\d{1,3})?$/.test(x))
      if (bad) e.forwarders = `${bad} 不是 IP 或网段`
      else if (list.length > 64) e.forwarders = "最多 64 条"
    }
    if (tsubasa && d.site.trim() && !/^([a-z0-9]([a-z0-9-]*[a-z0-9])?\.)+[a-z][a-z0-9-]*$/i.test(d.site.trim())) e.site = "填一个域名，不带 https:// 和端口"
    for (const h of hosts) Object.assign(e, validateHost(h))
    return e
  }

  function showErrors(e: Record<string, string>) {
    setErrors(e)
    if (e.password) setShowKey(true)
    // 等错误渲染出来，把焦点放到第一个出错的字段
    requestAnimationFrame(() => formRef.current?.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus())
  }

  async function submit(ev: React.FormEvent) {
    ev.preventDefault()
    const e = validate()
    if (Object.keys(e).length) return showErrors(e)

    const body: Record<string, unknown> = {
      node_id: d.node_id,
      protocol: d.protocol,
      traffic_rate: Number(d.rate),
      user_speed_mbps: d.speed.trim() ? Number(d.speed) : null,
      user_burst_mb: d.burstOn ? Math.round(Number(d.burstGb) * 1024) : null,
      user_burst_mbps: d.burstOn ? Number(d.burstMbps) : null,
      relay_to: canRelay && d.relay && d.relay_to ? d.relay_to : null,
    }
    if (ss) Object.assign(body, { port: Number(d.port), method: d.method, password: d.password.trim(), forwarders: splitForwarders(d.forwarders) })
    else if (tsubasa) Object.assign(body, { port: Number(d.port), password: d.password.trim(), site: d.site.trim() })

    setSaving(true)
    const creating = !current
    let ib: Inbound
    try {
      ib = current ? await api.put<Inbound>(`/inbounds/${current.id}`, body) : await api.post<Inbound>("/inbounds", body)
      setCurrent(ib)
    } catch (err) {
      setSaving(false)
      if (onAuthError(err)) return
      const x = explainError(err, nameOfTag)
      if (x.field) showErrors({ [x.field]: x.text })
      else toast.error(x.text)
      return
    }

    const problems: string[] = []
    const fail = (what: string, err: unknown) => {
      if (!onAuthError(err)) problems.push(`${what}：${explainError(err, nameOfTag).text}`)
    }

    // 接入地址：删掉移除的、新建新加的、更新改过的
    const keep = new Set(hosts.flatMap((h) => (h.id ? [h.id] : [])))
    for (const id of [...baseHosts.current.keys()]) {
      if (keep.has(id)) continue
      try {
        await api.del(`/hosts/${id}`)
        baseHosts.current.delete(id)
      } catch (err) {
        fail(`移除接入地址 ${baseHosts.current.get(id)?.address ?? ""}`, err)
      }
    }
    const created = new Map<string, string>()
    for (const h of hosts) {
      try {
        if (!h.id) {
          const saved = await api.post<Host>("/hosts", hostBody(h, ib.id))
          baseHosts.current.set(saved.id, saved)
          created.set(h.key, saved.id)
        } else {
          const base = baseHosts.current.get(h.id)
          if (!base || hostChanged(h, base)) baseHosts.current.set(h.id, await api.put<Host>(`/hosts/${h.id}`, hostBody(h, ib.id)))
        }
      } catch (err) {
        fail(`接入地址 ${h.address}`, err)
      }
    }
    if (created.size) setHosts((hs) => hs.map((h) => (created.has(h.key) ? { ...h, id: created.get(h.key) } : h)))

    // 用户组：把这条线路加进勾选的组、从取消的组里去掉（组会自动同步成员的授权）
    for (const g of data.groups) {
      const was = savedGroupIds.current.includes(g.id)
      const now = groupIds.includes(g.id)
      if (was === now) continue
      const ids = splitIds(g.inbound_ids).filter((x) => x !== ib.id)
      if (now) ids.push(ib.id)
      try {
        await api.put(`/user-groups/${g.id}`, { name: g.name, remark: g.remark, inbound_ids: ids.join(",") })
        savedGroupIds.current = now ? [...savedGroupIds.current, g.id] : savedGroupIds.current.filter((x) => x !== g.id)
      } catch (err) {
        fail(`用户组「${g.name}」`, err)
      }
    }

    // 单独授权：按整份名单覆盖，来自用户组的授权不受影响
    if (direct !== null && !sameSet(direct, savedDirect.current)) {
      try {
        await api.put(`/inbounds/${ib.id}/users`, { user_ids: direct })
        savedDirect.current = direct
      } catch (err) {
        fail("可用用户", err)
      }
    }

    setSaving(false)
    if (problems.length) {
      toast.error(creating ? "入站已创建，但有些设置没保存成功" : "入站已保存，但有些设置没保存成功", { description: problems.join("；") })
      await onSaved(false)
      return
    }
    toast.success(creating ? "已添加入站，节点马上会收到新配置" : "已保存，节点马上会收到新配置")
    await onSaved(true)
  }

  // ── 界面 ──────────────────────────────────────────────────────

  const err = (k: string) => errors[k]
  const invalid = (k: string) => (errors[k] ? true : undefined)
  const described = (k: string, id: string) => (errors[k] ? `${id}-error` : undefined)

  const rateNote = `用户在这条线路上用 1 GB 记 ${parseFloat(rate.toFixed(2))} GB；便宜的线路可以填 0.2、0.5。`
  const keyNote = !current
    ? "已随机生成，一般不用改。"
    : d.password !== originalKey
      ? null
      : "所有用户共用这个服务端密钥（再加各自的用户密钥）。"

  return (
    <>
      <SheetHeader className="border-b">
        <SheetTitle>{current ? (title ? `编辑「${title}」` : "编辑入站") : "添加入站"}</SheetTitle>
        <SheetDescription>
          {current ? `${node?.name ?? "未知节点"} · ${protocolLabel(current)}。保存后立即下发到节点。` : "入站就是用户订阅里的一条线路。保存后立即下发到节点。"}
        </SheetDescription>
        <nav aria-label="表单分区" className="-mx-2 mt-1 flex flex-wrap gap-0.5">
          {SECTIONS.map((s) => (
            <Button key={s.id} type="button" variant="ghost" size="xs" onClick={() => jumpTo(s.id)}>
              {s.label}
            </Button>
          ))}
        </nav>
      </SheetHeader>

      <form ref={formRef} onSubmit={submit} noValidate aria-label={current ? "编辑入站" : "添加入站"} className="flex min-h-0 flex-1 flex-col">
        <div className="flex-1 overflow-y-auto p-4">
          <FieldGroup className="gap-8">
            {/* ── 基本 ── */}
            <FieldSet id={sectionId("basic")} tabIndex={-1} className="scroll-mt-4 outline-none">
              <FieldLegend>基本</FieldLegend>
              <FieldGroup>
                <Field data-invalid={invalid("node_id")}>
                  <FieldLabel htmlFor="inbound-node">
                    节点 <span className="text-destructive" aria-hidden>*</span>
                  </FieldLabel>
                  <Select items={nodeItems} value={d.node_id || null} onValueChange={(v) => setNode((v as string | null) ?? "")} required>
                    <SelectTrigger
                      id="inbound-node"
                      className="w-full"
                      aria-invalid={invalid("node_id")}
                      aria-describedby={described("node_id", "inbound-node")}
                    >
                      <SelectValue placeholder="选择节点" />
                    </SelectTrigger>
                    <SelectContent>
                      {nodeItems.map((n) => (
                        <SelectItem key={n.value} value={n.value}>
                          {n.label}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                  {node?.disabled ? <FieldDescription>这个节点已停用：线路不会下发，也不会出现在订阅里。</FieldDescription> : null}
                  {err("node_id") ? <FieldError id="inbound-node-error">{err("node_id")}</FieldError> : null}
                </Field>

                <FieldSet>
                  <FieldLegend variant="label">协议</FieldLegend>
                  <RadioGroup
                    value={d.protocol}
                    onValueChange={(v) => setProtocol(v as InboundProtocol)}
                    disabled={!!current}
                    className="grid gap-2 sm:grid-cols-2"
                  >
                    {PROTOCOLS.map((p) => (
                      <FieldLabel key={p.value} htmlFor={`inbound-protocol-${p.value}`}>
                        <Field orientation="horizontal" data-disabled={current ? true : undefined}>
                          <FieldContent>
                            <FieldTitle>{p.title}</FieldTitle>
                            <FieldDescription>{p.description}</FieldDescription>
                          </FieldContent>
                          <RadioGroupItem value={p.value} id={`inbound-protocol-${p.value}`} />
                        </Field>
                      </FieldLabel>
                    ))}
                  </RadioGroup>
                  {current ? <FieldDescription>协议创建后不能改；要换协议，请新建一个入站。</FieldDescription> : null}
                </FieldSet>

                {hasPort ? (
                  <>
                    <div className={ss ? "grid gap-5 sm:grid-cols-[9rem_minmax(0,1fr)]" : "grid gap-5 sm:grid-cols-[9rem]"}>
                      <Field data-invalid={invalid("port")}>
                        <FieldLabel htmlFor="inbound-port">
                          端口 <span className="text-destructive" aria-hidden>*</span>
                        </FieldLabel>
                        <InputGroup>
                          <InputGroupInput
                            id="inbound-port"
                            required
                            inputMode="numeric"
                            autoComplete="off"
                            spellCheck={false}
                            value={d.port}
                            aria-invalid={invalid("port")}
                            aria-describedby={described("port", "inbound-port")}
                            onChange={(e) => setPort(e.target.value.trim())}
                          />
                          <InputGroupAddon align="inline-end">
                            <InputGroupButton
                              size="icon-xs"
                              aria-label="换一个随机端口"
                              title="随机端口"
                              onClick={() => setPort(String(randomPort(usedPorts)))}
                            >
                              <DicesIcon />
                            </InputGroupButton>
                          </InputGroupAddon>
                        </InputGroup>
                        {err("port") ? <FieldError id="inbound-port-error">{err("port")}</FieldError> : null}
                      </Field>
                      {ss ? (
                        <Field data-invalid={invalid("method")}>
                          <FieldLabel htmlFor="inbound-method">加密方式</FieldLabel>
                          <Select items={METHOD_ITEMS} value={d.method} onValueChange={(v) => v && setMethod(v as string)}>
                            <SelectTrigger id="inbound-method" className="w-full font-mono text-xs" aria-invalid={invalid("method")}>
                              <SelectValue />
                            </SelectTrigger>
                            <SelectContent>
                              {METHOD_ITEMS.map((m) => (
                                <SelectItem key={m.value} value={m.value} className="font-mono text-xs">
                                  {m.label}
                                </SelectItem>
                              ))}
                            </SelectContent>
                          </Select>
                          {err("method") ? <FieldError>{err("method")}</FieldError> : null}
                        </Field>
                      ) : null}
                    </div>
                    <FieldDescription className="-mt-2">客户端直连这个端口，节点的防火墙要放行它。</FieldDescription>

                    <Field data-invalid={invalid("password")}>
                      <FieldLabel htmlFor="inbound-key">
                        服务端密钥 <span className="text-destructive" aria-hidden>*</span>
                      </FieldLabel>
                      <InputGroup>
                        {showKey ? (
                          <InputGroupInput
                            id="inbound-key"
                            required
                            className="font-mono text-xs"
                            value={d.password}
                            autoComplete="off"
                            spellCheck={false}
                            autoCapitalize="none"
                            aria-invalid={invalid("password")}
                            aria-describedby={described("password", "inbound-key")}
                            onChange={(e) => {
                              patch({ password: e.target.value })
                              setKeyRenewed(false)
                            }}
                          />
                        ) : (
                          // 遮住时不用 type=password，免得浏览器把它当登录密码来存
                          <InputGroupInput
                            id="inbound-key"
                            readOnly
                            className="font-mono text-xs tracking-widest"
                            value={d.password ? "•".repeat(Math.min(d.password.length, 32)) : ""}
                            aria-description="已隐藏，点“显示密钥”查看或修改"
                            aria-invalid={invalid("password")}
                            aria-describedby={described("password", "inbound-key")}
                          />
                        )}
                        <InputGroupAddon align="inline-end">
                          <InputGroupButton
                            size="icon-xs"
                            aria-label={showKey ? "隐藏密钥" : "显示密钥"}
                            title={showKey ? "隐藏" : "显示"}
                            aria-pressed={showKey}
                            onClick={() => setShowKey((s) => !s)}
                          >
                            {showKey ? <EyeOffIcon /> : <EyeIcon />}
                          </InputGroupButton>
                          <CopyButton value={d.password} label="复制服务端密钥" size="icon-xs" />
                          <InputGroupButton
                            size="icon-xs"
                            aria-label="重新生成密钥"
                            title="重新生成"
                            onClick={() => {
                              patch({ password: newSsKey(d.method) })
                              setKeyRenewed(false)
                            }}
                          >
                            <RefreshCwIcon />
                          </InputGroupButton>
                        </InputGroupAddon>
                      </InputGroup>
                      {keyNote ? <FieldDescription>{keyNote}</FieldDescription> : null}
                      {current && d.password !== originalKey ? (
                        <p className="flex gap-1.5 text-sm text-warning">
                          <TriangleAlertIcon className="mt-0.5 size-4 shrink-0" aria-hidden />
                          {keyRenewed ? "换了加密方式，密钥也换了新的。" : "密钥改了。"}保存后，已在用的客户端要更新订阅才能连上。
                        </p>
                      ) : null}
                      {err("password") ? <FieldError id="inbound-key-error">{err("password")}</FieldError> : null}
                    </Field>

                    {tsubasa ? (
                      <Field data-invalid={invalid("site")}>
                        <FieldLabel htmlFor="inbound-site">伪装网站</FieldLabel>
                        <Input
                          id="inbound-site"
                          spellCheck={false}
                          autoComplete="off"
                          placeholder="留空则不伪装"
                          value={d.site}
                          aria-invalid={invalid("site")}
                          aria-describedby={described("site", "inbound-site")}
                          onChange={(e) => patch({ site: e.target.value })}
                        />
                        <FieldDescription>
                          流量看起来像浏览器在访问这个网站，别人来探测时看到的也是它。选一个支持 HTTP/3、离节点近的域名。节点要 0.5.0 以上，客户端更新订阅后生效。
                        </FieldDescription>
                        {err("site") ? <FieldError id="inbound-site-error">{err("site")}</FieldError> : null}
                      </Field>
                    ) : null}
                  </>
                ) : (
                  <FieldDescription>
                    {d.protocol === "nyx" ? "Nyx" : "AnyTLS"} 没有自己的端口：客户端连节点的 TLS 入口（{entryPort(node)} 端口），节点按接入地址的域名分流，证书由面板自动申请并下发。
                  </FieldDescription>
                )}
              </FieldGroup>
            </FieldSet>

            <FieldSeparator />

            {/* ── 路由 ── */}
            <FieldSet id={sectionId("route")} tabIndex={-1} className="scroll-mt-4 outline-none">
              <FieldLegend>路由</FieldLegend>
              {ss ? (
                <FieldGroup>
                  <FieldDescription>
                    Shadowsocks 入站只能直连。
                    {landingFor.length && receiver
                      ? `本节点是 ${landingFor.length} 条中转线路的落地，由端口最小的 Shadowsocks 入站接收${receiver.id === (current?.id ?? "draft") ? "，现在就是这个入站" : `（现在是 :${receiver.port}）`}。`
                      : ""}
                  </FieldDescription>
                  <Field data-invalid={invalid("forwarders")}>
                    <FieldLabel htmlFor="inbound-forwarders">外部转发出口</FieldLabel>
                    <Textarea
                      id="inbound-forwarders"
                      rows={3}
                      spellCheck={false}
                      autoComplete="off"
                      placeholder={"不用外部转发时留空\n例：154.83.12.34"}
                      className="font-mono text-xs"
                      value={d.forwarders}
                      aria-invalid={invalid("forwarders")}
                      aria-describedby={described("forwarders", "inbound-forwarders")}
                      onChange={(e) => patch({ forwarders: e.target.value })}
                    />
                    <FieldDescription>
                      这个端口前面接了别家的端口转发（比如 zf）时，填它的出口 IP 或网段，每行一个，并在转发那边开启“发送 PROXY 协议
                      V2+UDP”。节点会从中读出用户的真实 IP，用于在线设备和访问日志。先在这里保存、等节点生效，再去转发那边开启，否则这些线路会连不上。
                    </FieldDescription>
                    {err("forwarders") ? <FieldError id="inbound-forwarders-error">{err("forwarders")}</FieldError> : null}
                  </Field>
                </FieldGroup>
              ) : !canRelay ? (
                <FieldDescription>{tsubasa ? "Tsubasa" : "Nyx"} 入站直连出站。</FieldDescription>
              ) : (
                <FieldGroup>
                  <RadioGroup
                    value={d.relay ? "relay" : "direct"}
                    onValueChange={(v) => patch({ relay: v === "relay" })}
                    className="grid gap-2 sm:grid-cols-2"
                    aria-label="出口"
                  >
                    <FieldLabel htmlFor="inbound-route-direct">
                      <Field orientation="horizontal">
                        <FieldContent>
                          <FieldTitle>直连</FieldTitle>
                          <FieldDescription>用户流量从 {node?.name ?? "本节点"} 出去。</FieldDescription>
                        </FieldContent>
                        <RadioGroupItem value="direct" id="inbound-route-direct" />
                      </Field>
                    </FieldLabel>
                    <FieldLabel htmlFor="inbound-route-relay">
                      <Field orientation="horizontal" data-disabled={!relayItems.length || undefined}>
                        <FieldContent>
                          <FieldTitle>中转到落地节点</FieldTitle>
                          <FieldDescription>{node?.name ?? "本节点"} 不解密，原样转给落地，从落地出去。</FieldDescription>
                        </FieldContent>
                        <RadioGroupItem value="relay" id="inbound-route-relay" disabled={!relayItems.length} />
                      </Field>
                    </FieldLabel>
                  </RadioGroup>
                  {!relayItems.length ? (
                    <FieldDescription>还没有能做落地的节点：落地节点上要先有一个 Shadowsocks 入站。</FieldDescription>
                  ) : null}
                  {d.relay ? (
                    <Field data-invalid={invalid("relay_to")}>
                      <FieldLabel htmlFor="inbound-relay">
                        落地节点 <span className="text-destructive" aria-hidden>*</span>
                      </FieldLabel>
                      <Select items={relayItems} value={d.relay_to || null} onValueChange={(v) => patch({ relay_to: (v as string | null) ?? "" })} required>
                        <SelectTrigger
                          id="inbound-relay"
                          className="w-full"
                          aria-invalid={invalid("relay_to")}
                          aria-describedby={described("relay_to", "inbound-relay")}
                        >
                          <SelectValue placeholder="选择落地节点" />
                        </SelectTrigger>
                        <SelectContent>
                          {relayItems.map((t) => (
                            <SelectItem key={t.value} value={t.value}>
                              {t.label}
                            </SelectItem>
                          ))}
                        </SelectContent>
                      </Select>
                      <FieldDescription>
                        落地用它端口最小的 Shadowsocks 入站接收，面板自动选，不用单独配置。只列出有 Shadowsocks 入站的节点。
                      </FieldDescription>
                      {relayIssue ? (
                        <p className="flex gap-1.5 text-sm text-warning">
                          <TriangleAlertIcon className="mt-0.5 size-4 shrink-0" aria-hidden />
                          {relayIssue}，这条中转现在不通。
                        </p>
                      ) : null}
                      {err("relay_to") ? <FieldError id="inbound-relay-error">{err("relay_to")}</FieldError> : null}
                    </Field>
                  ) : null}
                </FieldGroup>
              )}
            </FieldSet>

            <FieldSeparator />

            {/* ── 计费与限速 ── */}
            <FieldSet id={sectionId("limits")} tabIndex={-1} className="scroll-mt-4 outline-none">
              <FieldLegend>计费与限速</FieldLegend>
              {relaying ? <FieldDescription>中转线路的限速和高速额度由落地执行。</FieldDescription> : null}
              <FieldGroup>
                <Field data-invalid={invalid("rate")}>
                  <FieldLabel htmlFor="inbound-rate">
                    计费倍率 <span className="text-destructive" aria-hidden>*</span>
                  </FieldLabel>
                  <InputGroup className="sm:max-w-48">
                    <InputGroupInput
                      id="inbound-rate"
                      required
                      inputMode="decimal"
                      autoComplete="off"
                      value={d.rate}
                      aria-invalid={invalid("rate")}
                      aria-describedby={described("rate", "inbound-rate")}
                      onChange={(e) => patch({ rate: e.target.value.trim() })}
                    />
                    <InputGroupAddon align="inline-end">
                      <InputGroupText>倍</InputGroupText>
                    </InputGroupAddon>
                  </InputGroup>
                  <FieldDescription>
                    {rateNote}
                    {!ss && d.relay ? "中转线路在中转机和落地各按实测记一次，填 1 就约按 2 倍扣量，不用再加倍。" : ""}
                  </FieldDescription>
                  {err("rate") ? <FieldError id="inbound-rate-error">{err("rate")}</FieldError> : null}
                </Field>

                <Field data-invalid={invalid("speed")}>
                  <FieldLabel htmlFor="inbound-speed">每用户限速</FieldLabel>
                  <InputGroup className="sm:max-w-48">
                    <InputGroupInput
                      id="inbound-speed"
                      inputMode="numeric"
                      autoComplete="off"
                      placeholder="不限"
                      value={d.speed}
                      aria-invalid={invalid("speed")}
                      aria-describedby={described("speed", "inbound-speed")}
                      onChange={(e) => patch({ speed: e.target.value.trim() })}
                    />
                    <InputGroupAddon align="inline-end">
                      <InputGroupText>Mbps</InputGroupText>
                    </InputGroupAddon>
                  </InputGroup>
                  <FieldDescription>每个用户在这条线路上的上传、下载各自不超过这个速度，多台设备共用。留空不限。</FieldDescription>
                  {err("speed") ? <FieldError id="inbound-speed-error">{err("speed")}</FieldError> : null}
                </Field>

                <Field orientation="horizontal">
                  <Switch
                    id="inbound-burst"
                    checked={d.burstOn}
                    onCheckedChange={(c) => {
                      patch({ burstOn: !!c })
                      clearError("burstGb")
                      clearError("burstMbps")
                    }}
                  />
                  <FieldContent>
                    <FieldLabel htmlFor="inbound-burst">高速额度</FieldLabel>
                    <FieldDescription>
                      每个用户先全速用掉这么多（上传 + 下载），之后限到较低的速度；不用时按这个速度回补，补满为止。
                    </FieldDescription>
                  </FieldContent>
                </Field>
                {d.burstOn ? (
                  <div className="grid gap-5 sm:grid-cols-2">
                    <Field data-invalid={invalid("burstGb")}>
                      <FieldLabel htmlFor="inbound-burst-gb">
                        额度 <span className="text-destructive" aria-hidden>*</span>
                      </FieldLabel>
                      <InputGroup>
                        <InputGroupInput
                          id="inbound-burst-gb"
                          required
                          inputMode="decimal"
                          autoComplete="off"
                          value={d.burstGb}
                          aria-invalid={invalid("burstGb")}
                          aria-describedby={described("burstGb", "inbound-burst-gb")}
                          onChange={(e) => patch({ burstGb: e.target.value.trim() })}
                        />
                        <InputGroupAddon align="inline-end">
                          <InputGroupText>GB</InputGroupText>
                        </InputGroupAddon>
                      </InputGroup>
                      {err("burstGb") ? <FieldError id="inbound-burst-gb-error">{err("burstGb")}</FieldError> : null}
                    </Field>
                    <Field data-invalid={invalid("burstMbps")}>
                      <FieldLabel htmlFor="inbound-burst-mbps">
                        用完后限速 <span className="text-destructive" aria-hidden>*</span>
                      </FieldLabel>
                      <InputGroup>
                        <InputGroupInput
                          id="inbound-burst-mbps"
                          required
                          inputMode="numeric"
                          autoComplete="off"
                          value={d.burstMbps}
                          aria-invalid={invalid("burstMbps")}
                          aria-describedby={described("burstMbps", "inbound-burst-mbps")}
                          onChange={(e) => patch({ burstMbps: e.target.value.trim() })}
                        />
                        <InputGroupAddon align="inline-end">
                          <InputGroupText>Mbps</InputGroupText>
                        </InputGroupAddon>
                      </InputGroup>
                      {err("burstMbps") ? <FieldError id="inbound-burst-mbps-error">{err("burstMbps")}</FieldError> : null}
                    </Field>
                  </div>
                ) : null}
              </FieldGroup>
            </FieldSet>

            <FieldSeparator />

            {/* ── 接入地址 ── */}
            <FieldSet id={sectionId("hosts")} tabIndex={-1} className="scroll-mt-4 outline-none">
              <FieldLegend>接入地址</FieldLegend>
              <FieldDescription>
                客户端连这里的地址和端口，订阅里每个接入地址是一个节点。可以加多个，比如一个直连、一个经国内转发入口。
                {!ss ? `地址填解析到 ${node?.name ?? "本节点"} 的域名：节点按域名分流，并自动申请证书。` : ""}
              </FieldDescription>
              <HostsEditor
                hosts={hosts}
                onChange={setHosts}
                errors={errors}
                onClearError={clearError}
                protocol={d.protocol}
                defaultPort={ss ? Number(d.port) || "" : entryPort(node)}
                entryPort={entryPort(node)}
                rate={rate}
                tag={tag}
                node={node}
                exitNode={exitNode}
                takenNames={takenNames}
                nodeDomains={nodeDomains}
                onDomainCreated={(nd) => setNodeDomains((x) => [...(x ?? []).filter((y) => y.fqdn !== nd.fqdn), nd])}
              />
            </FieldSet>

            <FieldSeparator />

            {/* ── 可用用户 ── */}
            <FieldSet id={sectionId("access")} tabIndex={-1} className="scroll-mt-4 outline-none">
              <FieldLegend>可用用户</FieldLegend>
              <AccessEditor
                groups={data.groups}
                groupIds={groupIds}
                onGroupIds={setGroupIds}
                viaGroup={viaGroup}
                users={users}
                usersError={usersError}
                onRetry={loadUsers}
                direct={direct}
                onDirect={setDirect}
              />
            </FieldSet>
          </FieldGroup>
        </div>

        <SheetFooter className="flex-row justify-end border-t">
          <Button type="button" variant="outline" onClick={onCancel}>
            取消
          </Button>
          <Button type="submit" disabled={saving}>
            {saving ? <Spinner data-icon="inline-start" /> : null}
            {current ? "保存" : "添加入站"}
          </Button>
        </SheetFooter>
      </form>
    </>
  )
}
