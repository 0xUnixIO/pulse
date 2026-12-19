import * as React from "react"
import { useNavigate } from "@tanstack/react-router"
import { EyeIcon, EyeOffIcon } from "lucide-react"

import { AuthShell } from "@/components/auth-shell"
import { extractToken, request } from "@/components/portal/request"
import { Button } from "@/components/ui/button"
import { Field, FieldDescription, FieldError, FieldGroup, FieldLabel, FieldSeparator } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput } from "@/components/ui/input-group"
import { Spinner } from "@/components/ui/spinner"

/**
 * 用户中心入口 /user。两种进入方式：
 * - 用户名 + 密码（/v1/user/login 只换回订阅令牌，不建会话）；
 * - 粘贴订阅链接：商店买的账户默认没有密码，只能这样进。
 */
export default function UserLoginPage() {
  const navigate = useNavigate()

  function enter(token: string) {
    navigate({ to: "/user/$token", params: { token }, replace: true })
  }

  return (
    <AuthShell title="用户中心" description="查看用量、复制订阅链接、续费和联系客服">
      <FieldGroup>
        <PasswordForm onToken={enter} />
        <FieldSeparator className="[&_[data-slot=field-separator-content]]:bg-card">没有密码？</FieldSeparator>
        <LinkForm onToken={enter} />
        <p className="text-center text-sm text-muted-foreground">
          还没有账户？
          <a href="/shop" className="ml-1 text-foreground underline underline-offset-4 hover:text-primary">
            购买套餐
          </a>
        </p>
      </FieldGroup>
    </AuthShell>
  )
}

function PasswordForm({ onToken }: { onToken: (token: string) => void }) {
  const [error, setError] = React.useState<{ field: "username" | "password"; text: string } | null>(null)
  const [loading, setLoading] = React.useState(false)
  const [show, setShow] = React.useState(false)
  const userRef = React.useRef<HTMLInputElement>(null)
  const passRef = React.useRef<HTMLInputElement>(null)

  async function submit(e: React.FormEvent<HTMLFormElement>) {
    e.preventDefault()
    const f = new FormData(e.currentTarget)
    const username = String(f.get("username") ?? "").trim()
    const password = String(f.get("password") ?? "")
    if (!username) {
      setError({ field: "username", text: "请输入用户名" })
      userRef.current?.focus()
      return
    }
    if (!password) {
      setError({ field: "password", text: "请输入密码" })
      passRef.current?.focus()
      return
    }
    setError(null)
    setLoading(true)
    try {
      const r = await request<{ sub_token?: string }>("/v1/user/login", { json: { username, password } })
      if (!r.sub_token) throw new Error("账户还没有订阅链接，请联系客服")
      onToken(r.sub_token)
    } catch (err) {
      setError({ field: "password", text: err instanceof Error ? err.message : "登录失败，请重试" })
      setLoading(false)
    }
  }

  const userError = error?.field === "username" ? error.text : null
  const passError = error?.field === "password" ? error.text : null

  return (
    <form onSubmit={submit} noValidate aria-label="用密码登录">
      <FieldGroup className="gap-4">
        <Field data-invalid={!!userError || undefined}>
          <FieldLabel htmlFor="user-username">用户名</FieldLabel>
          <Input
            ref={userRef}
            id="user-username"
            name="username"
            required
            autoComplete="username"
            autoCapitalize="none"
            autoCorrect="off"
            spellCheck={false}
            className="pointer-coarse:h-10"
            aria-invalid={!!userError || undefined}
            aria-describedby={userError ? "user-username-error" : undefined}
            onChange={() => error && setError(null)}
          />
          {userError ? <FieldError id="user-username-error">{userError}</FieldError> : null}
        </Field>
        <Field data-invalid={!!passError || undefined}>
          <FieldLabel htmlFor="user-password">密码</FieldLabel>
          <InputGroup className="pointer-coarse:h-10">
            <InputGroupInput
              ref={passRef}
              id="user-password"
              name="password"
              type={show ? "text" : "password"}
              required
              autoComplete="current-password"
              aria-invalid={!!passError || undefined}
              aria-describedby={passError ? "user-password-error" : undefined}
              onChange={() => error && setError(null)}
            />
            <InputGroupAddon align="inline-end">
              <InputGroupButton size="icon-xs" aria-label={show ? "隐藏密码" : "显示密码"} aria-pressed={show} onClick={() => setShow((s) => !s)}>
                {show ? <EyeOffIcon /> : <EyeIcon />}
              </InputGroupButton>
            </InputGroupAddon>
          </InputGroup>
          <div aria-live="polite">{passError ? <FieldError id="user-password-error">{passError}</FieldError> : null}</div>
        </Field>
        <Button type="submit" className="w-full pointer-coarse:h-10" disabled={loading}>
          {loading ? <Spinner data-icon="inline-start" /> : null}
          登录
        </Button>
      </FieldGroup>
    </form>
  )
}

function LinkForm({ onToken }: { onToken: (token: string) => void }) {
  const [error, setError] = React.useState<string | null>(null)
  const ref = React.useRef<HTMLInputElement>(null)

  function submit(e: React.FormEvent<HTMLFormElement>) {
    e.preventDefault()
    const raw = String(new FormData(e.currentTarget).get("link") ?? "")
    if (!raw.trim()) {
      setError("请粘贴订阅链接")
      ref.current?.focus()
      return
    }
    const token = extractToken(raw)
    if (!token) {
      setError("看起来不是订阅链接，请检查是否复制完整")
      ref.current?.focus()
      return
    }
    onToken(token)
  }

  return (
    <form onSubmit={submit} noValidate aria-label="用订阅链接进入">
      <Field data-invalid={!!error || undefined}>
        <FieldLabel htmlFor="user-link">订阅链接</FieldLabel>
        <div className="flex gap-2">
          <Input
            ref={ref}
            id="user-link"
            name="link"
            inputMode="url"
            autoComplete="off"
            autoCapitalize="none"
            autoCorrect="off"
            spellCheck={false}
            placeholder="https://…/sub/…"
            className="pointer-coarse:h-10"
            aria-invalid={!!error || undefined}
            aria-describedby={error ? "user-link-error" : "user-link-desc"}
            onChange={() => error && setError(null)}
          />
          <Button type="submit" variant="outline" className="pointer-coarse:h-10">
            进入
          </Button>
        </div>
        {error ? (
          <FieldError id="user-link-error">{error}</FieldError>
        ) : (
          <FieldDescription id="user-link-desc">也可以粘贴个人主页链接（…/user/…）。</FieldDescription>
        )}
      </Field>
    </form>
  )
}
