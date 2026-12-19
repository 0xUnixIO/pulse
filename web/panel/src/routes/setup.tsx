import * as React from "react"

import { AuthShell } from "@/components/auth-shell"
import { Button } from "@/components/ui/button"
import { Field, FieldDescription, FieldError, FieldGroup, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Spinner } from "@/components/ui/spinner"
import { api } from "@/lib/api"

export default function SetupPage() {
  const [error, setError] = React.useState<string | null>(null)
  const [loading, setLoading] = React.useState(false)

  async function submit(e: React.FormEvent<HTMLFormElement>) {
    e.preventDefault()
    const f = new FormData(e.currentTarget)
    const username = String(f.get("username")).trim()
    const password = String(f.get("password"))
    if (password.length < 8) return setError("密码至少 8 位")
    if (password !== f.get("confirm")) return setError("两次输入的密码不一致")
    setError(null)
    setLoading(true)
    try {
      await api.post("/auth/setup", { username, password })
      window.location.replace("/panel/login")
    } catch (err) {
      setError(err instanceof Error ? err.message : "初始化失败")
      setLoading(false)
    }
  }

  return (
    <AuthShell title="创建管理员" description="第一次使用，先设置管理员账号。">
      <form onSubmit={submit} aria-label="创建管理员">
        <FieldGroup>
          <Field>
            <FieldLabel htmlFor="username">用户名</FieldLabel>
            <Input id="username" name="username" required autoFocus autoComplete="username" autoCapitalize="none" autoCorrect="off" spellCheck={false} />
          </Field>
          <Field>
            <FieldLabel htmlFor="password">密码</FieldLabel>
            <Input id="password" name="password" type="password" required minLength={8} autoComplete="new-password" aria-describedby="password-hint" />
            <FieldDescription id="password-hint">至少 8 位。</FieldDescription>
          </Field>
          <Field data-invalid={!!error || undefined}>
            <FieldLabel htmlFor="confirm">再输一次密码</FieldLabel>
            <Input id="confirm" name="confirm" type="password" required autoComplete="new-password" aria-invalid={!!error || undefined} aria-describedby={error ? "setup-error" : undefined} />
            <div aria-live="polite">{error ? <FieldError id="setup-error">{error}</FieldError> : null}</div>
          </Field>
          <Button type="submit" className="w-full" disabled={loading}>
            {loading ? <Spinner data-icon="inline-start" /> : null}
            创建管理员
          </Button>
        </FieldGroup>
      </form>
    </AuthShell>
  )
}
