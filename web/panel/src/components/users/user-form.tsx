import * as React from "react"
import { addDays, addMonths, endOfDay, set } from "date-fns"
import { DicesIcon } from "lucide-react"
import { toast } from "sonner"

import { DatePicker, EXPIRY_PRESETS } from "@/components/date-picker"
import { LoadError } from "@/components/load-error"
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
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput } from "@/components/ui/input-group"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { SheetFooter } from "@/components/ui/sheet"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import { expiryLabel, formatBytes, formatDate } from "@/lib/format"
import type { Line } from "@/lib/lines"
import type { Plan, UserGroup } from "@/lib/types"

import { groupLines, LineFields } from "./user-lines"
import { bytesToGbText, errorText, nextResetAt, type PanelUser, parseGb, RESET_OPTIONS, splitIds } from "./shared"

type ErrorKey = "username" | "limit" | "plan" | "password"

/** bcrypt 只看前 72 字节，后端拒绝更长的密码。 */
const MAX_PASSWORD_BYTES = 72

/** 到期取当天 23:59:59（本地），与日期选择器一致：到期那天整天能用。 */
const dayEnd = (d: Date) => set(endOfDay(d), { milliseconds: 0 }).toISOString()

function generatePassword() {
  // 去掉容易看错的 0/O、1/I/l
  const chars = "ABCDEFGHJKMNPQRSTUVWXYZabcdefghjkmnpqrstuvwxyz23456789"
  return Array.from(crypto.getRandomValues(new Uint8Array(12)), (b) => chars[b % chars.length]).join("")
}

/**
 * 用户设置表单，新建和编辑共用。
 * 新建时连同用户组和线路一起填；编辑时线路在单独的标签页里。
 * 编辑只提交改过的字段，没动的字段（如精确到秒的到期时间）原样保留。
 */
export function UserForm({
  user,
  plans,
  groups,
  groupsError,
  lines,
  linesLoading,
  linesError,
  onRetryLines,
  onCreated,
  onSaved,
}: {
  user: PanelUser | null
  plans: Plan[]
  groups: UserGroup[] | null
  groupsError: string | null
  lines: Line[]
  linesLoading: boolean
  linesError: string | null
  onRetryLines: () => void
  onCreated?: (u: PanelUser, password: string) => Promise<void>
  onSaved?: () => Promise<void>
}) {
  const onAuthError = useAuthErrorHandler()
  // 打开表单时的值：只提交管理员改过的字段，期间别处的改动不会被旧值覆盖
  const [init] = React.useState(() => ({
    note: user?.note ?? "",
    expire: user ? (user.expire_at ?? null) : dayEnd(addMonths(new Date(), 1)),
    limit: user ? bytesToGbText(user.traffic_limit_bytes) : "100",
    strategy: user ? user.data_limit_reset_strategy || "no_reset" : "month",
    lastReset: user?.last_traffic_reset_at ?? null,
    // 基础额度与当前额度相同时留空（表示"与流量额度相同"）
    plan:
      user && user.plan_traffic_limit_bytes > 0 && user.plan_traffic_limit_bytes !== user.traffic_limit_bytes
        ? bytesToGbText(user.plan_traffic_limit_bytes)
        : "",
    autoReset: user?.auto_traffic_reset ?? false,
  }))

  const [planId, setPlanId] = React.useState<string | null>(null)
  const [username, setUsername] = React.useState("")
  const [note, setNote] = React.useState(init.note)
  const [expire, setExpire] = React.useState<string | null>(init.expire)
  const [limitText, setLimitText] = React.useState(init.limit)
  const [strategy, setStrategy] = React.useState(init.strategy)
  const [lastReset, setLastReset] = React.useState<string | null>(init.lastReset)
  const [planText, setPlanText] = React.useState(init.plan)
  const [autoReset, setAutoReset] = React.useState(init.autoReset)
  const [password, setPassword] = React.useState("")
  const [groupIds, setGroupIds] = React.useState<string[]>([])
  const [direct, setDirect] = React.useState<string[]>([])
  const [errors, setErrors] = React.useState<Partial<Record<ErrorKey, string>>>({})
  const [saving, setSaving] = React.useState(false)

  const refs = {
    username: React.useRef<HTMLInputElement>(null),
    limit: React.useRef<HTMLInputElement>(null),
    plan: React.useRef<HTMLInputElement>(null),
    password: React.useRef<HTMLInputElement>(null),
  }
  const periodic = strategy !== "no_reset"
  const next = user && periodic ? nextResetAt(strategy, lastReset, user.created_at) : null

  function clearError(k: ErrorKey) {
    if (errors[k]) setErrors((e) => ({ ...e, [k]: undefined }))
  }

  const planOptions = plans.filter((p) => p.enabled && p.duration_days > 0).sort((a, b) => a.sort_order - b.sort_order)

  function applyPlan(id: string) {
    const p = plans.find((x) => x.id === id)
    if (!p) return
    setPlanId(id)
    setLimitText(bytesToGbText(p.traffic_limit))
    setExpire(dayEnd(addDays(new Date(), p.duration_days)))
    setStrategy(p.data_limit_reset_strategy || "no_reset")
    setGroupIds(splitIds(p.user_group_ids).filter((g) => groups?.some((x) => x.id === g)))
    clearError("limit")
  }

  function validate() {
    const e: Partial<Record<ErrorKey, string>> = {}
    if (!user && !username.trim()) e.username = "请填写用户名"
    const limit = parseGb(limitText)
    if (limit === null) e.limit = "请输入不小于 0 的数字"
    const plan = parseGb(planText)
    if (user && periodic && plan === null) e.plan = "请输入不小于 0 的数字"
    if (new TextEncoder().encode(password).length > MAX_PASSWORD_BYTES) e.password = `密码太长，最多 ${MAX_PASSWORD_BYTES} 个字节`
    setErrors(e)
    const first = (["username", "limit", "plan", "password"] as const).find((k) => e[k])
    if (first) {
      refs[first].current?.focus()
      return null
    }
    return { limit: limit ?? 0, plan: plan ?? 0 }
  }

  async function submit(ev: React.FormEvent) {
    ev.preventDefault()
    const v = validate()
    if (!v) return
    if (user) await update(user, v)
    else await create(v)
  }

  async function create(v: { limit: number }) {
    setSaving(true)
    try {
      const locked = new Set(groupLines(groups ?? [], groupIds))
      const body: Record<string, unknown> = {
        username: username.trim(),
        note: note.trim(),
        traffic_limit_bytes: v.limit,
        data_limit_reset_strategy: strategy,
        // 后端在同一个事务里加入用户组、授权组线路；inbound_ids 只放单独授权的
        group_ids: groupIds,
        inbound_ids: direct.filter((id) => !locked.has(id)),
      }
      if (expire) body.expire_at = expire
      if (password) body.password = password
      const created = await api.post<PanelUser>("/users", body)
      toast.success(`已创建 ${created.username}`)
      await onCreated?.(created, password)
    } catch (e) {
      if (onAuthError(e)) return
      const msg = errorText(e, "创建失败")
      if (/already exists/i.test(msg)) {
        setErrors({ username: "这个用户名已被占用" })
        refs.username.current?.focus()
      } else {
        toast.error(msg)
      }
    } finally {
      setSaving(false)
    }
  }

  async function update(u: PanelUser, v: { limit: number; plan: number }) {
    const body: Record<string, unknown> = {}
    if (note.trim() !== init.note) body.note = note.trim()
    if (expire !== init.expire) body.expire_at = expire
    if (strategy !== init.strategy) body.data_limit_reset_strategy = strategy
    const limitChanged = limitText.trim() !== init.limit
    if (limitChanged) body.traffic_limit_bytes = v.limit
    if (periodic) {
      // 改了额度时一并给出基础额度，否则后端会让基础额度跟着额度走
      if (limitChanged || planText.trim() !== init.plan) body.plan_traffic_limit_bytes = planText.trim() ? v.plan : v.limit
      if (lastReset !== init.lastReset) {
        if (lastReset) body.last_traffic_reset_at = lastReset
        else body.clear_last_traffic_reset_at = true
      }
    }
    if (autoReset !== init.autoReset) body.auto_traffic_reset = autoReset
    if (password) body.password = password
    if (Object.keys(body).length === 0) {
      toast("没有需要保存的改动")
      return
    }
    setSaving(true)
    try {
      await api.put(`/users/${u.id}`, body)
      toast.success("已保存", { description: password ? "新密码已生效，用户在自助页的登录已全部退出。" : undefined })
      await onSaved?.()
    } catch (e) {
      if (!onAuthError(e)) toast.error(errorText(e, "保存失败"))
    } finally {
      setSaving(false)
    }
  }

  const invalid = (k: ErrorKey) => (errors[k] ? true : undefined)
  const describedBy = (k: ErrorKey) => (errors[k] ? `user-${k}-error` : undefined)

  const quota = (
    <FieldSet>
      <FieldLegend>流量与有效期</FieldLegend>
      <FieldGroup>
        <Field>
          <FieldLabel htmlFor="user-expire">到期日</FieldLabel>
          <DatePicker id="user-expire" value={expire} onChange={setExpire} presets={EXPIRY_PRESETS} emptyLabel="永久有效" />
          <FieldDescription>{expire ? `${formatDate(expire)} 到期（${expiryLabel(expire).text}）。` : "不会过期。"}</FieldDescription>
        </Field>
        <Field data-invalid={invalid("limit")}>
          <FieldLabel htmlFor="user-limit">流量额度</FieldLabel>
          <InputGroup>
            <InputGroupInput
              ref={refs.limit}
              id="user-limit"
              inputMode="decimal"
              autoComplete="off"
              placeholder="不限"
              value={limitText}
              aria-invalid={invalid("limit")}
              aria-describedby={describedBy("limit")}
              onChange={(e) => {
                setLimitText(e.target.value)
                clearError("limit")
              }}
            />
            <InputGroupAddon align="inline-end">GB</InputGroupAddon>
          </InputGroup>
          <FieldDescription>
            留空或 0 为不限。{user ? `本周期已用 ${formatBytes(user.used_bytes)}。` : ""}
          </FieldDescription>
          {errors.limit ? <FieldError id="user-limit-error">{errors.limit}</FieldError> : null}
        </Field>
        <Field>
          <FieldLabel htmlFor="user-strategy">流量重置周期</FieldLabel>
          <Select items={RESET_OPTIONS} value={strategy} onValueChange={(v) => v && setStrategy(v)}>
            <SelectTrigger id="user-strategy" className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {RESET_OPTIONS.map((o) => (
                <SelectItem key={o.value} value={o.value}>
                  {o.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <FieldDescription>到了周期自动清零已用流量。</FieldDescription>
        </Field>
        {user && periodic ? (
          <>
            <Field>
              <FieldLabel htmlFor="user-last-reset">上次重置</FieldLabel>
              <DatePicker id="user-last-reset" value={lastReset} onChange={setLastReset} emptyLabel="从未重置（从注册时算）" dayEdge="start" />
              <FieldDescription>
                {next ? (next.getTime() <= Date.now() ? "周期已满，一分钟内会自动重置。" : `下次自动重置：${formatDate(next)}。`) : null}
                改这里可以调整每个周期从哪天开始。
              </FieldDescription>
            </Field>
            <Field data-invalid={invalid("plan")}>
              <FieldLabel htmlFor="user-plan-limit">重置后的额度</FieldLabel>
              <InputGroup>
                <InputGroupInput
                  ref={refs.plan}
                  id="user-plan-limit"
                  inputMode="decimal"
                  autoComplete="off"
                  placeholder="与流量额度相同"
                  value={planText}
                  aria-invalid={invalid("plan")}
                  aria-describedby={describedBy("plan")}
                  onChange={(e) => {
                    setPlanText(e.target.value)
                    clearError("plan")
                  }}
                />
                <InputGroupAddon align="inline-end">GB</InputGroupAddon>
              </InputGroup>
              <FieldDescription>套餐的基础额度。续费、流量包叠加上去的部分在周期重置时清掉，额度恢复成这个值。</FieldDescription>
              {errors.plan ? <FieldError id="user-plan-error">{errors.plan}</FieldError> : null}
            </Field>
          </>
        ) : null}
        {user ? (
          <Field orientation="horizontal">
            <FieldContent>
              <FieldLabel htmlFor="user-auto-reset">流量用完自动重置</FieldLabel>
              <FieldDescription>剩余有效期超过 30 天时，自动清零已用流量，到期日提前 30 天。</FieldDescription>
            </FieldContent>
            <Switch id="user-auto-reset" checked={autoReset} onCheckedChange={setAutoReset} />
          </Field>
        ) : null}
      </FieldGroup>
    </FieldSet>
  )

  const account = (
    <FieldSet>
      <FieldLegend>账号</FieldLegend>
      <FieldGroup>
        {!user ? (
          <Field data-invalid={invalid("username")}>
            <FieldLabel htmlFor="user-username">
              用户名 <span className="text-destructive" aria-hidden>*</span>
            </FieldLabel>
            <Input
              ref={refs.username}
              id="user-username"
              name="username"
              required
              autoComplete="off"
              spellCheck={false}
              autoCapitalize="none"
              value={username}
              aria-invalid={invalid("username")}
              aria-describedby={describedBy("username")}
              onChange={(e) => {
                setUsername(e.target.value)
                clearError("username")
              }}
            />
            <FieldDescription>创建后不能修改。</FieldDescription>
            {errors.username ? <FieldError id="user-username-error">{errors.username}</FieldError> : null}
          </Field>
        ) : null}
        <Field>
          <FieldLabel htmlFor="user-note">备注</FieldLabel>
          <Input id="user-note" name="note" autoComplete="off" value={note} onChange={(e) => setNote(e.target.value)} />
        </Field>
        <Field data-invalid={invalid("password")}>
          <FieldLabel htmlFor="user-password">{user ? "新的自助页密码" : "自助页密码"}</FieldLabel>
          <InputGroup>
            <InputGroupInput
              ref={refs.password}
              id="user-password"
              name="new-password"
              autoComplete="new-password"
              spellCheck={false}
              autoCapitalize="none"
              className="font-mono"
              placeholder={user ? "不修改" : "不设置"}
              value={password}
              aria-invalid={invalid("password")}
              aria-describedby={describedBy("password")}
              onChange={(e) => {
                setPassword(e.target.value)
                clearError("password")
              }}
            />
            <InputGroupAddon align="inline-end">
              <InputGroupButton
                onClick={() => {
                  setPassword(generatePassword())
                  clearError("password")
                }}
              >
                <DicesIcon />
                随机生成
              </InputGroupButton>
            </InputGroupAddon>
          </InputGroup>
          <FieldDescription>
            {user
              ? "留空则不修改。改了以后，用户在自助页的登录会全部退出。"
              : "用户可以用用户名和这个密码登录自助页；不设置则只能通过订阅链接进入。"}
          </FieldDescription>
          {errors.password ? <FieldError id="user-password-error">{errors.password}</FieldError> : null}
        </Field>
      </FieldGroup>
    </FieldSet>
  )

  let linesSection: React.ReactNode = null
  if (!user) {
    const err = groupsError ?? linesError
    linesSection = err ? (
      <LoadError title="线路加载失败" message={err} onRetry={onRetryLines} />
    ) : !groups || linesLoading ? (
      <div className="flex flex-col gap-3">
        <Skeleton className="h-5 w-24" />
        <Skeleton className="h-40 w-full" />
      </div>
    ) : (
      <FieldSet>
        <FieldLegend>线路</FieldLegend>
        <FieldGroup>
          <LineFields idPrefix="new-user" groups={groups} lines={lines} groupIds={groupIds} onGroupIds={setGroupIds} direct={direct} onDirect={setDirect} />
        </FieldGroup>
      </FieldSet>
    )
  }

  return (
    <form onSubmit={submit} className="flex min-h-0 flex-1 flex-col" aria-label={user ? "用户设置" : "添加用户"} noValidate>
      <div className="flex-1 overflow-y-auto p-4">
        <FieldGroup>
          {!user && planOptions.length > 0 ? (
            <>
              <Field>
                <FieldLabel htmlFor="user-from-plan">按套餐填写</FieldLabel>
                <Select
                  items={planOptions.map((p) => ({ label: p.name, value: p.id }))}
                  value={planId}
                  onValueChange={(v) => v && applyPlan(v)}
                >
                  <SelectTrigger id="user-from-plan" className="w-full">
                    <SelectValue placeholder="选择套餐（可选）" />
                  </SelectTrigger>
                  <SelectContent>
                    {planOptions.map((p) => (
                      <SelectItem key={p.id} value={p.id}>
                        {p.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <FieldDescription>自动填好流量额度、到期日、重置周期和用户组，之后仍可修改。</FieldDescription>
              </Field>
              <FieldSeparator />
            </>
          ) : null}
          {user ? quota : account}
          <FieldSeparator />
          {user ? account : quota}
          {linesSection ? (
            <>
              <FieldSeparator />
              {linesSection}
            </>
          ) : null}
        </FieldGroup>
      </div>
      <SheetFooter className="flex-row justify-end border-t">
        <Button type="submit" disabled={saving}>
          {saving ? <Spinner data-icon="inline-start" /> : null}
          {user ? "保存" : "添加用户"}
        </Button>
      </SheetFooter>
    </form>
  )
}
