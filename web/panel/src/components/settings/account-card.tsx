import * as React from "react"
import { useNavigate } from "@tanstack/react-router"
import { EyeIcon, EyeOffIcon } from "lucide-react"
import { toast } from "sonner"

import { LoadError } from "@/components/load-error"
import { Button } from "@/components/ui/button"
import { Card, CardContent, CardDescription, CardFooter, CardHeader, CardTitle } from "@/components/ui/card"
import { Field, FieldDescription, FieldError, FieldGroup, FieldLabel, FieldSeparator } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput } from "@/components/ui/input-group"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import { clearToken } from "@/lib/auth"

import { errorMessage, useLoad } from "./use-load"

/** bcrypt 只看前 72 字节，后端拒绝更长的密码。 */
const MAX_PASSWORD_BYTES = 72

class WrongPassword extends Error {}

/** 改管理员凭据。当前密码不对时后端回 400 "invalid current password"（不是 401，不会被当成登录失效）。 */
async function putCredentials(body: { username: string; old_password: string; new_password: string }) {
  try {
    await api.put("/auth/credentials", body)
  } catch (e) {
    if (e instanceof Error && e.message === "invalid current password") throw new WrongPassword()
    if (e instanceof Error && e.message === "password too long") throw new Error("新密码太长")
    throw e
  }
}

type Errors = { username?: string; password?: string; confirm?: string; current?: string }
const FIELD_ID: Record<keyof Errors, string> = { username: "admin-username", password: "admin-password", confirm: "admin-confirm", current: "admin-current" }

export function AccountCard() {
  const onAuthError = useAuthErrorHandler()
  const navigate = useNavigate()
  const me = useLoad<{ username: string }>("/auth/me")
  const [username, setUsername] = React.useState<string | null>(null)
  const [password, setPassword] = React.useState("")
  const [confirm, setConfirm] = React.useState("")
  const [current, setCurrent] = React.useState("")
  const [show, setShow] = React.useState(false)
  const [errors, setErrors] = React.useState<Errors>({})
  const [saving, setSaving] = React.useState(false)
  const name = username ?? me.data?.username ?? ""

  function clear(k: keyof Errors) {
    if (errors[k]) setErrors((e) => ({ ...e, [k]: undefined }))
  }

  async function submit(ev: React.FormEvent) {
    ev.preventDefault()
    const e: Errors = {}
    const u = name.trim()
    if (!u) e.username = "请填写用户名"
    if (password) {
      if (password.length < 8) e.password = "至少 8 位"
      else if (new TextEncoder().encode(password).length > MAX_PASSWORD_BYTES) e.password = `最多 ${MAX_PASSWORD_BYTES} 个字节（约 ${MAX_PASSWORD_BYTES} 个英文字符）`
      if (confirm !== password) e.confirm = "两次输入的新密码不一致"
    } else if (confirm) {
      e.password = "请填写新密码"
    }
    if (!current) e.current = "请填写当前密码"
    setErrors(e)
    const first = (Object.keys(FIELD_ID) as (keyof Errors)[]).find((k) => e[k])
    if (first) {
      document.getElementById(FIELD_ID[first])?.focus()
      return
    }
    if (u === me.data?.username && !password) {
      toast.info("用户名和密码都没有改动")
      return
    }
    setSaving(true)
    try {
      await putCredentials({ username: u, old_password: current, new_password: password })
      // 后端改完会清掉所有登录会话，当前这个也失效了
      toast.success("已保存，请用新的账号密码重新登录")
      clearToken()
      navigate({ to: "/panel/login" })
    } catch (err) {
      setSaving(false)
      if (err instanceof WrongPassword) {
        setErrors({ current: "当前密码不对" })
        document.getElementById(FIELD_ID.current)?.focus()
        return
      }
      if (!onAuthError(err)) toast.error(errorMessage(err, "保存失败"))
    }
  }

  const invalid = (k: keyof Errors) => ({
    "aria-invalid": !!errors[k] || undefined,
    "aria-describedby": errors[k] ? `${FIELD_ID[k]}-error` : undefined,
  })
  const err = (k: keyof Errors) => (errors[k] ? <FieldError id={`${FIELD_ID[k]}-error`}>{errors[k]}</FieldError> : null)

  return (
    <Card>
      <CardHeader>
        <CardTitle>管理员账号</CardTitle>
        <CardDescription>改了用户名或密码后，所有已登录的地方（包括这里）都要重新登录。</CardDescription>
      </CardHeader>
      {me.error && !me.data ? (
        <CardContent>
          <LoadError message={me.error} onRetry={me.reload} />
        </CardContent>
      ) : !me.data ? (
        <CardContent className="flex flex-col gap-3">
          <Skeleton className="h-8 w-full" />
          <Skeleton className="h-8 w-full" />
        </CardContent>
      ) : (
        <form onSubmit={submit} noValidate aria-label="管理员账号" className="flex flex-col gap-4">
          <CardContent>
            <FieldGroup>
              <Field data-invalid={!!errors.username || undefined}>
                <FieldLabel htmlFor="admin-username">
                  用户名 <span className="text-destructive" aria-hidden>*</span>
                </FieldLabel>
                <Input
                  id="admin-username"
                  required
                  autoComplete="username"
                  autoCapitalize="none"
                  spellCheck={false}
                  className="sm:max-w-xs"
                  value={name}
                  onChange={(e) => {
                    setUsername(e.target.value)
                    clear("username")
                  }}
                  {...invalid("username")}
                />
                {err("username")}
              </Field>
              <div className="grid gap-4 sm:grid-cols-2">
                <Field data-invalid={!!errors.password || undefined}>
                  <FieldLabel htmlFor="admin-password">新密码</FieldLabel>
                  <InputGroup>
                    <InputGroupInput
                      id="admin-password"
                      type={show ? "text" : "password"}
                      autoComplete="new-password"
                      value={password}
                      onChange={(e) => {
                        setPassword(e.target.value)
                        clear("password")
                      }}
                      {...invalid("password")}
                    />
                    <InputGroupAddon align="inline-end">
                      <InputGroupButton size="icon-xs" aria-label={show ? "隐藏新密码" : "显示新密码"} aria-pressed={show} onClick={() => setShow((s) => !s)}>
                        {show ? <EyeOffIcon /> : <EyeIcon />}
                      </InputGroupButton>
                    </InputGroupAddon>
                  </InputGroup>
                  <FieldDescription>不改密码就留空。至少 8 位。</FieldDescription>
                  {err("password")}
                </Field>
                <Field data-invalid={!!errors.confirm || undefined}>
                  <FieldLabel htmlFor="admin-confirm">再输一次新密码</FieldLabel>
                  <Input
                    id="admin-confirm"
                    type={show ? "text" : "password"}
                    autoComplete="new-password"
                    value={confirm}
                    onChange={(e) => {
                      setConfirm(e.target.value)
                      clear("confirm")
                    }}
                    {...invalid("confirm")}
                  />
                  {err("confirm")}
                </Field>
              </div>
              <FieldSeparator />
              <Field data-invalid={!!errors.current || undefined}>
                <FieldLabel htmlFor="admin-current">
                  当前密码 <span className="text-destructive" aria-hidden>*</span>
                </FieldLabel>
                <Input
                  id="admin-current"
                  type="password"
                  required
                  autoComplete="current-password"
                  className="sm:max-w-xs"
                  value={current}
                  onChange={(e) => {
                    setCurrent(e.target.value)
                    clear("current")
                  }}
                  {...invalid("current")}
                />
                <FieldDescription>确认是你本人在改。</FieldDescription>
                {err("current")}
              </Field>
            </FieldGroup>
          </CardContent>
          <CardFooter className="justify-end">
            <Button type="submit" disabled={saving}>
              {saving ? <Spinner data-icon="inline-start" /> : null}
              保存并重新登录
            </Button>
          </CardFooter>
        </form>
      )}
    </Card>
  )
}
