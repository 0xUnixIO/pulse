import * as React from "react"
import { toast } from "sonner"

import { useConfirm } from "@/components/confirm"
import { StatusBadge } from "@/components/status-badge"
import { Button } from "@/components/ui/button"
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog"
import { Field, FieldDescription, FieldError, FieldGroup, FieldLabel } from "@/components/ui/field"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"

import { type CfZone, cfErrorText, errorText } from "./shared"
import { TokenInput } from "./token-input"

type TokenInfo = { has_token: boolean; token: string }

/**
 * 全局 Cloudflare 令牌（/v1/settings/cf-token）。面板给节点签证书走 DNS-01：
 * 域名在"域名"列表里时用那个域名自己的令牌，不在时用这个。后端只回遮住的值。
 */
export function CertTokenCard() {
  const onAuthError = useAuthErrorHandler()
  const confirm = useConfirm()
  const [info, setInfo] = React.useState<TokenInfo | null>(null)
  const [error, setError] = React.useState<string | null>(null)
  const [editing, setEditing] = React.useState(false)
  const [session, setSession] = React.useState(0)

  const load = React.useCallback(async () => {
    try {
      setInfo(await api.get<TokenInfo>("/settings/cf-token"))
      setError(null)
    } catch (e) {
      if (!onAuthError(e)) setError(errorText(e, "读取失败"))
    }
  }, [onAuthError])

  React.useEffect(() => {
    load()
  }, [load])

  function edit() {
    setSession((s) => s + 1)
    setEditing(true)
  }

  function clear() {
    confirm({
      title: "清除证书验证令牌？",
      description: "不在域名列表里的域名将无法自动签发或续期证书。列表里的域名用各自的令牌，不受影响。",
      confirmText: "清除令牌",
      destructive: true,
      onConfirm: async () => {
        await api.put("/settings/cf-token", { token: "" })
        toast.success("已清除证书验证令牌")
        await load()
      },
    })
  }

  return (
    <Card>
      <CardHeader>
        <CardTitle>证书验证令牌</CardTitle>
        <CardDescription>
          面板给节点签 HTTPS 证书时，要在 Cloudflare 写一条临时 TXT 记录。域名在上面的列表里就用它自己的令牌；不在列表里的用这个令牌。
        </CardDescription>
        <CardAction>
          <Button variant="outline" size="sm" onClick={edit} disabled={!info}>
            {info?.has_token ? "更换令牌" : "设置令牌"}
          </Button>
        </CardAction>
      </CardHeader>
      <CardContent>
        {info ? (
          info.has_token ? (
            <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
              <StatusBadge tone="success">已设置</StatusBadge>
              <code className="font-mono text-sm text-muted-foreground">{info.token}</code>
              <Button variant="link" size="sm" className="h-auto px-0 text-muted-foreground" onClick={clear}>
                清除
              </Button>
            </div>
          ) : (
            <StatusBadge tone="muted">未设置</StatusBadge>
          )
        ) : error ? (
          <p className="text-sm text-destructive" role="alert">
            读取失败：{error}
            <Button variant="link" size="sm" className="h-auto px-1" onClick={load}>
              重试
            </Button>
          </p>
        ) : (
          <Skeleton className="h-5 w-48" />
        )}
      </CardContent>

      <Dialog open={editing} onOpenChange={setEditing}>
        <DialogContent className="sm:max-w-md">
          <TokenForm key={session} replacing={!!info?.has_token} onClose={() => setEditing(false)} onSaved={load} />
        </DialogContent>
      </Dialog>
    </Card>
  )
}

function TokenForm({ replacing, onClose, onSaved }: { replacing: boolean; onClose: () => void; onSaved: () => Promise<void> }) {
  const onAuthError = useAuthErrorHandler()
  const [token, setToken] = React.useState("")
  const [tokenError, setTokenError] = React.useState<string | null>(null)
  const [saving, setSaving] = React.useState(false)
  const ref = React.useRef<HTMLInputElement>(null)

  function failed(msg: string) {
    setTokenError(msg)
    ref.current?.focus()
  }

  async function submit(e: React.FormEvent) {
    e.preventDefault()
    const t = token.trim()
    if (!t) return failed("请填写 API 令牌")
    setSaving(true)
    try {
      // 先确认令牌能用：保存后看不到原文，填错了不容易发现
      let zones: CfZone[]
      try {
        zones = (await api.post<{ zones: CfZone[] | null }>("/cf-domains/verify-token", { cf_token: t })).zones ?? []
      } catch (err) {
        if (!onAuthError(err)) failed(cfErrorText(errorText(err, "校验失败")))
        return
      }
      if (!zones.length) return failed("令牌有效，但它管不到任何域名。创建令牌时在「区域资源」里选上要签证书的域名。")
      try {
        await api.put("/settings/cf-token", { token: t })
      } catch (err) {
        if (!onAuthError(err)) toast.error(errorText(err, "保存失败"))
        return
      }
      toast.success(`已保存，这个令牌能管理 ${zones.length} 个域名`)
      onClose()
      await onSaved()
    } finally {
      setSaving(false)
    }
  }

  return (
    <form onSubmit={submit} noValidate className="grid gap-4" aria-label="证书验证令牌">
      <DialogHeader>
        <DialogTitle>{replacing ? "更换证书验证令牌" : "设置证书验证令牌"}</DialogTitle>
        <DialogDescription>保存前会先用 Cloudflare 校验令牌。</DialogDescription>
      </DialogHeader>
      <FieldGroup>
        <Field data-invalid={!!tokenError || undefined}>
          <FieldLabel htmlFor="cert-token">
            API 令牌 <span className="text-destructive" aria-hidden>*</span>
          </FieldLabel>
          <TokenInput
            id="cert-token"
            inputRef={ref}
            value={token}
            invalid={!!tokenError}
            describedBy={tokenError ? "cert-token-error" : "cert-token-help"}
            onChange={(v) => {
              setToken(v)
              if (tokenError) setTokenError(null)
            }}
          />
          {tokenError ? (
            <FieldError id="cert-token-error">{tokenError}</FieldError>
          ) : (
            <FieldDescription id="cert-token-help">需要「区域 → DNS → 编辑」权限，区域资源要包含所有要签证书的域名。保存后只显示首尾 4 位。</FieldDescription>
          )}
        </Field>
      </FieldGroup>
      <DialogFooter>
        <Button type="submit" disabled={saving}>
          {saving ? <Spinner data-icon="inline-start" /> : null}
          保存令牌
        </Button>
      </DialogFooter>
    </form>
  )
}
