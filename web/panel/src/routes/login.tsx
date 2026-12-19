import * as React from "react"
import { EyeIcon, EyeOffIcon } from "lucide-react"

import { AuthShell } from "@/components/auth-shell"
import { Button } from "@/components/ui/button"
import { Field, FieldError, FieldGroup, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput } from "@/components/ui/input-group"
import { Spinner } from "@/components/ui/spinner"
import { api } from "@/lib/api"
import { setToken } from "@/lib/auth"

export default function LoginPage() {
  const [error, setError] = React.useState<string | null>(null)
  const [loading, setLoading] = React.useState(false)
  const [show, setShow] = React.useState(false)

  async function submit(e: React.FormEvent<HTMLFormElement>) {
    e.preventDefault()
    const f = new FormData(e.currentTarget)
    setError(null)
    setLoading(true)
    try {
      const data = await api.post<{ token: string }>("/auth/login", { username: String(f.get("username")), password: String(f.get("password")) })
      setToken(data.token)
      // 整页跳转，路由按新的登录态重新初始化
      window.location.replace("/panel/dashboard")
    } catch (err) {
      const msg = err instanceof Error ? err.message : ""
      setError(/429|too many/i.test(msg) ? "尝试次数过多，请稍后再试" : /401|invalid|unauthor/i.test(msg) ? "用户名或密码错误" : msg || "登录失败")
      setLoading(false)
    }
  }

  return (
    <AuthShell title="登录管理后台">
      <form onSubmit={submit} aria-label="登录">
        <FieldGroup>
          <Field>
            <FieldLabel htmlFor="username">用户名</FieldLabel>
            <Input id="username" name="username" required autoFocus autoComplete="username" autoCapitalize="none" autoCorrect="off" spellCheck={false} />
          </Field>
          <Field data-invalid={!!error || undefined}>
            <FieldLabel htmlFor="password">密码</FieldLabel>
            <InputGroup>
              <InputGroupInput
                id="password"
                name="password"
                type={show ? "text" : "password"}
                required
                autoComplete="current-password"
                aria-invalid={!!error || undefined}
                aria-describedby={error ? "login-error" : undefined}
              />
              <InputGroupAddon align="inline-end">
                <InputGroupButton size="icon-xs" aria-label={show ? "隐藏密码" : "显示密码"} aria-pressed={show} onClick={() => setShow((s) => !s)}>
                  {show ? <EyeOffIcon /> : <EyeIcon />}
                </InputGroupButton>
              </InputGroupAddon>
            </InputGroup>
            <div aria-live="polite">{error ? <FieldError id="login-error">{error}</FieldError> : null}</div>
          </Field>
          <Button type="submit" className="w-full" disabled={loading}>
            {loading ? <Spinner data-icon="inline-start" /> : null}
            登录
          </Button>
        </FieldGroup>
      </form>
    </AuthShell>
  )
}
