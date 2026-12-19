import * as React from "react"
import { toast } from "sonner"

import { StatusBadge, type Tone } from "@/components/status-badge"
import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog"
import { Field, FieldContent, FieldDescription, FieldError, FieldGroup, FieldLabel, FieldLegend, FieldSet, FieldTitle } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Spinner } from "@/components/ui/spinner"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"

import { type CfDomain, type CfZone, cfErrorText, errorText } from "./shared"
import { TokenInput } from "./token-input"

const TOKEN_HELP = "在 Cloudflare 控制台「我的个人资料 → API 令牌」里用「编辑区域 DNS」模板创建。保存后只显示首尾 4 位。"

function zoneStatus(status: string): { tone: Tone; text: string } {
  switch (status) {
    case "active":
      return { tone: "success", text: "已生效" }
    case "pending":
      return { tone: "warning", text: "待生效（还没改 NS）" }
    case "moved":
      return { tone: "destructive", text: "已迁走" }
    case "deactivated":
      return { tone: "muted", text: "已停用" }
    default:
      return { tone: "muted", text: status || "状态未知" }
  }
}

/** 校验令牌，返回它能管理的域名。失败时抛出已经换成人话的错误。 */
async function verifyToken(token: string): Promise<CfZone[]> {
  const r = await api.post<{ zones: CfZone[] | null }>("/cf-domains/verify-token", { cf_token: token })
  return r.zones ?? []
}

// ─── 添加域名：先校验令牌，再选它能管理的域名 ────────────────────────────

export function AddDomainDialog({
  open,
  session,
  existing,
  onOpenChange,
  onDone,
}: {
  open: boolean
  session: number
  existing: CfDomain[]
  onOpenChange: (open: boolean) => void
  onDone: () => Promise<void>
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md">
        <AddDomainFlow key={session} existing={existing} onClose={() => onOpenChange(false)} onDone={onDone} />
      </DialogContent>
    </Dialog>
  )
}

function AddDomainFlow({ existing, onClose, onDone }: { existing: CfDomain[]; onClose: () => void; onDone: () => Promise<void> }) {
  const onAuthError = useAuthErrorHandler()
  const [step, setStep] = React.useState<"token" | "zones">("token")
  const [token, setToken] = React.useState("")
  const [tokenError, setTokenError] = React.useState<string | null>(null)
  const [verifying, setVerifying] = React.useState(false)
  const [zones, setZones] = React.useState<CfZone[]>([])
  const [picked, setPicked] = React.useState<Set<string>>(new Set())
  const [pickError, setPickError] = React.useState<string | null>(null)
  const [remark, setRemark] = React.useState("")
  const [saving, setSaving] = React.useState(false)
  const tokenRef = React.useRef<HTMLInputElement>(null)
  const firstZoneRef = React.useRef<HTMLButtonElement>(null)
  const firstRender = React.useRef(true)
  const added = new Map(existing.map((d) => [d.zone_id, d]))

  // 换步骤后把焦点放到新步骤的第一个控件上（首次打开由对话框自己处理）
  React.useEffect(() => {
    if (firstRender.current) {
      firstRender.current = false
      return
    }
    if (step === "zones") firstZoneRef.current?.focus()
    else tokenRef.current?.focus()
  }, [step])

  function tokenFailed(msg: string) {
    setTokenError(msg)
    tokenRef.current?.focus()
  }

  async function verify(e: React.FormEvent) {
    e.preventDefault()
    if (!token.trim()) return tokenFailed("请填写 API 令牌")
    setVerifying(true)
    try {
      const list = await verifyToken(token.trim())
      if (!list.length) return tokenFailed("令牌有效，但它管不到任何域名。创建令牌时在「区域资源」里选上要管理的域名。")
      setZones(list)
      const fresh = list.filter((z) => !added.has(z.id))
      setPicked(new Set(fresh.length === 1 ? fresh.map((z) => z.id) : []))
      setPickError(null)
      setStep("zones")
    } catch (err) {
      if (!onAuthError(err)) tokenFailed(cfErrorText(errorText(err, "校验失败")))
    } finally {
      setVerifying(false)
    }
  }

  async function save(e: React.FormEvent) {
    e.preventDefault()
    const chosen = zones.filter((z) => picked.has(z.id))
    if (!chosen.length) {
      setPickError("至少选一个域名")
      firstZoneRef.current?.focus()
      return
    }
    setSaving(true)
    try {
      const ok: CfDomain[] = []
      const failed: string[] = []
      for (const z of chosen) {
        try {
          ok.push(await api.post<CfDomain>("/cf-domains", { cf_token: token.trim(), zone_id: z.id, zone_name: z.name, remark: remark.trim() }))
        } catch (err) {
          if (onAuthError(err)) return
          failed.push(`${z.name}：${errorText(err)}`)
        }
      }
      // 把新域名的 A/AAAA/CNAME 记录导入节点域名，入站马上就能选到
      let imported = 0
      const syncFailed: string[] = []
      for (const d of ok) {
        try {
          imported += (await api.post<{ synced: number }>("/node-domains/sync", { cf_domain_id: d.id })).synced
        } catch (err) {
          if (onAuthError(err)) return
          syncFailed.push(d.zone_name)
        }
      }
      const fresh = ok.filter((d) => !added.has(d.zone_id)).length
      const parts = [
        fresh ? `已添加 ${fresh} 个域名` : "",
        ok.length - fresh ? `已更新 ${ok.length - fresh} 个域名的令牌` : "",
        imported ? `导入了 ${imported} 个节点域名` : "",
      ].filter(Boolean)
      if (parts.length) toast.success(parts.join("，"))
      if (syncFailed.length) toast.warning(`${syncFailed.join("、")} 的节点域名没能导入，稍后在域名的「⋯」菜单里点「同步节点域名」。`)
      await onDone()
      if (failed.length) {
        toast.error(failed.map(cfErrorText).join("\n"))
        setPicked(new Set(chosen.filter((z) => !ok.some((d) => d.zone_id === z.id)).map((z) => z.id)))
      } else {
        onClose()
      }
    } finally {
      setSaving(false)
    }
  }

  if (step === "token") {
    return (
      <form onSubmit={verify} noValidate className="grid gap-4" aria-label="填写 API 令牌">
        <DialogHeader>
          <DialogTitle>添加域名</DialogTitle>
          <DialogDescription>第 1 步，共 2 步：填入 Cloudflare API 令牌，面板会列出它能管理的域名。</DialogDescription>
        </DialogHeader>
        <FieldGroup>
          <Field data-invalid={!!tokenError || undefined}>
            <FieldLabel htmlFor="add-domain-token">
              API 令牌 <span className="text-destructive" aria-hidden>*</span>
            </FieldLabel>
            <TokenInput
              id="add-domain-token"
              inputRef={tokenRef}
              value={token}
              invalid={!!tokenError}
              describedBy={tokenError ? "add-domain-token-error" : "add-domain-token-help"}
              onChange={(v) => {
                setToken(v)
                if (tokenError) setTokenError(null)
              }}
            />
            {tokenError ? (
              <FieldError id="add-domain-token-error">{tokenError}</FieldError>
            ) : (
              <FieldDescription id="add-domain-token-help">{TOKEN_HELP}</FieldDescription>
            )}
          </Field>
        </FieldGroup>
        <DialogFooter>
          <Button type="submit" disabled={verifying}>
            {verifying ? <Spinner data-icon="inline-start" /> : null}
            验证令牌
          </Button>
        </DialogFooter>
      </form>
    )
  }

  return (
    <form onSubmit={save} noValidate className="grid gap-4" aria-label="选择域名">
      <DialogHeader>
        <DialogTitle>添加域名</DialogTitle>
        <DialogDescription>第 2 步，共 2 步：选择要在面板里管理的域名。</DialogDescription>
      </DialogHeader>
      <FieldGroup>
        <FieldSet data-invalid={!!pickError || undefined}>
          <FieldLegend variant="label">域名</FieldLegend>
          <FieldDescription>这个令牌能管理 {zones.length} 个域名。</FieldDescription>
          <div className="-m-1 flex max-h-64 flex-col gap-2 overflow-y-auto p-1">
            {zones.map((z, i) => {
              const id = `add-domain-zone-${z.id}`
              const st = zoneStatus(z.status)
              return (
                <FieldLabel key={z.id} htmlFor={id}>
                  <Field orientation="horizontal">
                    <Checkbox
                      id={id}
                      ref={i === 0 ? firstZoneRef : undefined}
                      checked={picked.has(z.id)}
                      aria-invalid={!!pickError || undefined}
                      onCheckedChange={(checked) => {
                        setPicked((prev) => {
                          const next = new Set(prev)
                          if (checked) next.add(z.id)
                          else next.delete(z.id)
                          return next
                        })
                        setPickError(null)
                      }}
                    />
                    <FieldContent>
                      <FieldTitle className="break-all">{z.name}</FieldTitle>
                      <FieldDescription className="flex flex-wrap items-center gap-x-3">
                        <StatusBadge tone={st.tone}>{st.text}</StatusBadge>
                        {added.has(z.id) ? <span>已添加，选上会换成这个令牌</span> : null}
                      </FieldDescription>
                    </FieldContent>
                  </Field>
                </FieldLabel>
              )
            })}
          </div>
          {pickError ? <FieldError>{pickError}</FieldError> : null}
        </FieldSet>
        <Field>
          <FieldLabel htmlFor="add-domain-remark">备注</FieldLabel>
          <Input id="add-domain-remark" name="remark" autoComplete="off" placeholder="如：主账号" value={remark} onChange={(e) => setRemark(e.target.value)} />
          <FieldDescription>显示在域名列表里，方便区分不同账号的令牌。</FieldDescription>
        </Field>
      </FieldGroup>
      <DialogFooter>
        <Button type="button" variant="outline" onClick={() => setStep("token")} disabled={saving}>
          上一步
        </Button>
        <Button type="submit" disabled={saving}>
          {saving ? <Spinner data-icon="inline-start" /> : null}
          {picked.size > 1 ? `添加 ${picked.size} 个域名` : "添加域名"}
        </Button>
      </DialogFooter>
    </form>
  )
}

// ─── 更换某个域名的令牌（顺带改备注） ─────────────────────────────────────

export function ReplaceTokenDialog({
  domain,
  open,
  session,
  onOpenChange,
  onDone,
}: {
  domain: CfDomain | undefined
  open: boolean
  session: number
  onOpenChange: (open: boolean) => void
  onDone: () => Promise<void>
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md">
        {domain ? <ReplaceTokenForm key={session} domain={domain} onClose={() => onOpenChange(false)} onDone={onDone} /> : null}
      </DialogContent>
    </Dialog>
  )
}

function ReplaceTokenForm({ domain, onClose, onDone }: { domain: CfDomain; onClose: () => void; onDone: () => Promise<void> }) {
  const onAuthError = useAuthErrorHandler()
  const [token, setToken] = React.useState("")
  const [tokenError, setTokenError] = React.useState<string | null>(null)
  const [remark, setRemark] = React.useState(domain.remark)
  const [saving, setSaving] = React.useState(false)
  const tokenRef = React.useRef<HTMLInputElement>(null)

  function tokenFailed(msg: string) {
    setTokenError(msg)
    tokenRef.current?.focus()
  }

  async function submit(e: React.FormEvent) {
    e.preventDefault()
    if (!token.trim()) return tokenFailed("请填写新的 API 令牌")
    setSaving(true)
    try {
      let zones: CfZone[]
      try {
        zones = await verifyToken(token.trim())
      } catch (err) {
        if (!onAuthError(err)) tokenFailed(cfErrorText(errorText(err, "校验失败")))
        return
      }
      if (!zones.some((z) => z.id === domain.zone_id)) return tokenFailed(`这个令牌管不到 ${domain.zone_name}，请确认令牌的「区域资源」包含它。`)
      try {
        await api.post<CfDomain>("/cf-domains", { cf_token: token.trim(), zone_id: domain.zone_id, zone_name: domain.zone_name, remark: remark.trim() })
      } catch (err) {
        if (!onAuthError(err)) toast.error(errorText(err, "保存失败"))
        return
      }
      toast.success(`已更换「${domain.zone_name}」的令牌`)
      await onDone()
      onClose()
    } finally {
      setSaving(false)
    }
  }

  return (
    <form onSubmit={submit} noValidate className="grid gap-4" aria-label="更换令牌">
      <DialogHeader>
        <DialogTitle className="break-all">更换「{domain.zone_name}」的令牌</DialogTitle>
        <DialogDescription>原令牌失效，或要换成别的 Cloudflare 账号时用。保存前会先确认新令牌能管理这个域名。</DialogDescription>
      </DialogHeader>
      <FieldGroup>
        <Field data-invalid={!!tokenError || undefined}>
          <FieldLabel htmlFor="replace-token">
            新的 API 令牌 <span className="text-destructive" aria-hidden>*</span>
          </FieldLabel>
          <TokenInput
            id="replace-token"
            inputRef={tokenRef}
            value={token}
            invalid={!!tokenError}
            describedBy={tokenError ? "replace-token-error" : "replace-token-help"}
            onChange={(v) => {
              setToken(v)
              if (tokenError) setTokenError(null)
            }}
          />
          {tokenError ? (
            <FieldError id="replace-token-error">{tokenError}</FieldError>
          ) : (
            <FieldDescription id="replace-token-help">
              现在用的是 <code className="font-mono">{domain.cf_token}</code>。{TOKEN_HELP}
            </FieldDescription>
          )}
        </Field>
        <Field>
          <FieldLabel htmlFor="replace-token-remark">备注</FieldLabel>
          <Input id="replace-token-remark" name="remark" autoComplete="off" value={remark} onChange={(e) => setRemark(e.target.value)} />
        </Field>
      </FieldGroup>
      <DialogFooter>
        <Button type="submit" disabled={saving}>
          {saving ? <Spinner data-icon="inline-start" /> : null}
          更换令牌
        </Button>
      </DialogFooter>
    </form>
  )
}
