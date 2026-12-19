import * as React from "react"
import { ArchiveIcon, CloudUploadIcon, HistoryIcon, MoreHorizontalIcon, RotateCwIcon } from "lucide-react"
import { toast } from "sonner"

import { useConfirm } from "@/components/confirm"
import { LoadError } from "@/components/load-error"
import { StatusBadge } from "@/components/status-badge"
import { Button } from "@/components/ui/button"
import { Card, CardAction, CardContent, CardDescription, CardFooter, CardHeader, CardTitle } from "@/components/ui/card"
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu"
import { Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty"
import { Field, FieldDescription, FieldError, FieldGroup, FieldLabel, FieldLegend, FieldSet } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { InputGroup, InputGroupAddon, InputGroupInput } from "@/components/ui/input-group"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"
import { formatBytes, formatDateTime, formatRelative } from "@/lib/format"

import { errorMessage, useLoad } from "./use-load"

/** GET 不返回 Secret Key（只写不读）。 */
type BackupSettings = {
  account_id: string
  access_key_id: string
  bucket_name: string
  interval_hours: string
  keep_count: string
  last_at: string
}

type BackupObject = { key: string; last_modified: string; size: number }

/** Secret Key 看不到，其余三项都填了就当已配置（后端要求四项齐全）。 */
function configured(s: BackupSettings | null) {
  return !!s && !!s.account_id && !!s.access_key_id && !!s.bucket_name
}

export function BackupCards() {
  const settings = useLoad<BackupSettings>("/settings/backup")
  return (
    <>
      <BackupSettingsCard settings={settings} />
      <BackupFilesCard settings={settings} />
    </>
  )
}

type Errors = Partial<Record<"account" | "bucket" | "access" | "secret" | "interval" | "keep", string>>
const FIELD_ID: Record<keyof Errors, string> = {
  account: "r2-account",
  bucket: "r2-bucket",
  access: "r2-access",
  secret: "r2-secret",
  interval: "backup-interval",
  keep: "backup-keep",
}

function BackupSettingsCard({ settings }: { settings: ReturnType<typeof useLoad<BackupSettings>> }) {
  const data = settings.data
  return (
    <Card>
      <CardHeader>
        <CardTitle>备份到 Cloudflare R2</CardTitle>
        <CardDescription>把整个数据库打包上传到 R2。不含登录会话、访问日志和证书私钥。</CardDescription>
        {data ? (
          <CardAction>
            {!configured(data) ? (
              <StatusBadge tone="muted">未配置</StatusBadge>
            ) : Number(data.interval_hours) > 0 ? (
              <StatusBadge tone="success">每 {Number(data.interval_hours)} 小时自动备份</StatusBadge>
            ) : (
              <StatusBadge tone="warning">没开自动备份</StatusBadge>
            )}
          </CardAction>
        ) : null}
      </CardHeader>
      {settings.error && !data ? (
        <CardContent>
          <LoadError message={settings.error} onRetry={settings.reload} />
        </CardContent>
      ) : !data ? (
        <CardContent className="flex flex-col gap-3">
          <Skeleton className="h-8 w-full" />
          <Skeleton className="h-8 w-full" />
        </CardContent>
      ) : (
        <BackupForm key={[data.account_id, data.bucket_name, data.access_key_id, data.interval_hours, data.keep_count].join("|")} data={data} onSaved={settings.reload} />
      )}
    </Card>
  )
}

function BackupForm({ data, onSaved }: { data: BackupSettings; onSaved: () => Promise<unknown> }) {
  const onAuthError = useAuthErrorHandler()
  const [f, setF] = React.useState({
    account: data.account_id,
    bucket: data.bucket_name,
    access: data.access_key_id,
    secret: "",
    interval: data.interval_hours,
    keep: data.keep_count,
  })
  const [errors, setErrors] = React.useState<Errors>({})
  const [saving, setSaving] = React.useState(false)
  const saved = configured(data)

  function set(k: keyof Errors, v: string) {
    setF((x) => ({ ...x, [k]: v }))
    if (errors[k]) setErrors((e) => ({ ...e, [k]: undefined }))
  }

  async function submit(ev: React.FormEvent) {
    ev.preventDefault()
    const v = Object.fromEntries(Object.entries(f).map(([k, x]) => [k, x.trim()])) as typeof f
    const e: Errors = {}
    const any = v.account || v.bucket || v.access || v.secret
    if (v.account && !/^[A-Za-z0-9]+$/.test(v.account)) e.account = "只能有字母和数字"
    else if (any && !v.account) e.account = "请填写 Account ID"
    if (v.bucket && !/^[A-Za-z0-9._-]+$/.test(v.bucket)) e.bucket = "只能有字母、数字和 - _ ."
    else if (any && !v.bucket) e.bucket = "请填写 Bucket 名称"
    if (any && !v.access) e.access = "请填写 Access Key ID"
    if (any && !saved && !v.secret) e.secret = "请填写 Secret Access Key"
    if (v.interval && !/^\d+$/.test(v.interval)) e.interval = "填整数小时，0 表示不自动备份"
    if (v.keep && !/^\d+$/.test(v.keep)) e.keep = "填整数，0 表示全部保留"
    setErrors(e)
    const first = (Object.keys(FIELD_ID) as (keyof Errors)[]).find((k) => e[k])
    if (first) {
      document.getElementById(FIELD_ID[first])?.focus()
      return
    }
    setSaving(true)
    try {
      await api.put("/settings/backup", {
        account_id: v.account,
        bucket_name: v.bucket,
        access_key_id: v.access,
        // 留空表示不改
        secret_key: v.secret,
        interval_hours: v.interval,
        keep_count: v.keep,
      })
      toast.success("已保存备份设置")
      await onSaved()
    } catch (err) {
      if (!onAuthError(err)) toast.error(errorMessage(err, "保存失败"))
    } finally {
      setSaving(false)
    }
  }

  const field = (k: keyof Errors, label: string, input: React.ReactNode, description?: React.ReactNode) => (
    <Field data-invalid={!!errors[k] || undefined}>
      <FieldLabel htmlFor={FIELD_ID[k]}>{label}</FieldLabel>
      {input}
      {description ? <FieldDescription>{description}</FieldDescription> : null}
      {errors[k] ? <FieldError id={`${FIELD_ID[k]}-error`}>{errors[k]}</FieldError> : null}
    </Field>
  )
  const props = (k: keyof Errors) => ({
    id: FIELD_ID[k],
    value: f[k],
    onChange: (e: React.ChangeEvent<HTMLInputElement>) => set(k, e.target.value),
    "aria-invalid": !!errors[k] || undefined,
    "aria-describedby": errors[k] ? `${FIELD_ID[k]}-error` : undefined,
    autoComplete: "off",
    autoCapitalize: "none",
    spellCheck: false,
  })

  return (
    <form onSubmit={submit} noValidate aria-label="备份设置" className="flex flex-col gap-4">
      <CardContent>
        <FieldGroup>
          <FieldSet>
            <FieldLegend variant="label">R2 存储桶</FieldLegend>
            <FieldDescription>在 Cloudflare 后台「R2 → 管理 API 令牌」创建一个能读写这个存储桶的令牌。</FieldDescription>
            <div className="grid gap-4 sm:grid-cols-2">
              {field("account", "Account ID", <Input {...props("account")} className="font-mono" />)}
              {field("bucket", "Bucket 名称", <Input {...props("bucket")} className="font-mono" />)}
              {field("access", "Access Key ID", <Input {...props("access")} className="font-mono" />)}
              {field(
                "secret",
                "Secret Access Key",
                <Input {...props("secret")} type="password" autoComplete="new-password" className="font-mono" placeholder={saved ? "已保存，不显示" : undefined} />,
                saved ? "留空表示不改。" : undefined,
              )}
            </div>
          </FieldSet>
          <FieldSet>
            <FieldLegend variant="label">自动备份</FieldLegend>
            <div className="grid gap-4 sm:grid-cols-2">
              {field(
                "interval",
                "间隔",
                <InputGroup>
                  <InputGroupInput {...props("interval")} inputMode="numeric" placeholder="0" />
                  <InputGroupAddon align="inline-end">小时</InputGroupAddon>
                </InputGroup>,
                "0 或留空表示不自动备份，比如 24 是每天一次。",
              )}
              {field(
                "keep",
                "保留",
                <InputGroup>
                  <InputGroupInput {...props("keep")} inputMode="numeric" placeholder="全部" />
                  <InputGroupAddon align="inline-end">份</InputGroupAddon>
                </InputGroup>,
                "只留最新的几份，更早的自动删除。0 或留空表示全部保留。",
              )}
            </div>
          </FieldSet>
        </FieldGroup>
      </CardContent>
      <CardFooter className="justify-end">
        <Button type="submit" disabled={saving}>
          {saving ? <Spinner data-icon="inline-start" /> : null}
          保存
        </Button>
      </CardFooter>
    </form>
  )
}

function BackupFilesCard({ settings }: { settings: ReturnType<typeof useLoad<BackupSettings>> }) {
  const onAuthError = useAuthErrorHandler()
  const confirm = useConfirm()
  const ready = configured(settings.data)
  const [list, setList] = React.useState<BackupObject[] | null>(null)
  const [listError, setListError] = React.useState<string | null>(null)
  const [running, setRunning] = React.useState(false)
  const lastAt = settings.data?.last_at

  // 列表要连 R2：只在配置好以后读
  const loadList = React.useCallback(async () => {
    setListError(null)
    try {
      const r = await api.get<{ backups: BackupObject[] }>("/settings/backup/list")
      setList(r.backups ?? [])
    } catch (e) {
      if (!onAuthError(e)) setListError(errorMessage(e, "读取备份列表失败"))
    }
  }, [onAuthError])

  React.useEffect(() => {
    if (ready) loadList()
  }, [ready, loadList])

  async function runNow() {
    setRunning(true)
    try {
      await api.post<{ ok: boolean; last_at: string }>("/settings/backup/run", {})
      toast.success("已备份到 R2")
      await Promise.all([settings.reload(), loadList()])
    } catch (e) {
      if (!onAuthError(e)) toast.error(errorMessage(e, "备份失败"))
    } finally {
      setRunning(false)
    }
  }

  function restore(b: BackupObject) {
    confirm({
      title: `用 ${formatDateTime(b.last_modified)} 的备份覆盖当前数据？`,
      description: (
        <>
          用户、节点、线路、套餐、订单和设置都会变回备份时的样子，之后的改动全部丢失，无法撤销；管理员密码也会变回当时的。
          还原后节点配置会自动重新下发。建议先「立即备份」留一份当前数据。
        </>
      ),
      confirmText: "覆盖并还原",
      destructive: true,
      onConfirm: async () => {
        await api.post("/settings/backup/restore", { key: b.key })
        toast.success(`已还原到 ${formatDateTime(b.last_modified)} 的备份`)
        await settings.reload()
      },
    })
  }

  return (
    <Card>
      <CardHeader>
        <CardTitle>备份文件</CardTitle>
        <CardDescription>
          {!settings.data ? null : lastAt ? (
            <span title={formatDateTime(lastAt)}>上次备份 {formatRelative(lastAt)}。</span>
          ) : ready ? (
            "还没有备份过。"
          ) : (
            "先填好上面的 R2 设置。"
          )}
        </CardDescription>
        {ready ? (
          <CardAction className="flex gap-2">
            <Button variant="ghost" size="icon-sm" aria-label="刷新备份列表" onClick={loadList}>
              <RotateCwIcon />
            </Button>
            <Button variant="outline" size="sm" disabled={running} onClick={runNow}>
              {running ? <Spinner data-icon="inline-start" /> : <CloudUploadIcon data-icon="inline-start" />}
              立即备份
            </Button>
          </CardAction>
        ) : null}
      </CardHeader>
      {ready ? (
        <CardContent>
          {listError && list === null ? (
            <LoadError message={listError} onRetry={loadList} title="读取备份列表失败" />
          ) : list === null ? (
            <div className="flex flex-col gap-2">
              {Array.from({ length: 3 }, (_, i) => (
                <Skeleton key={i} className="h-8 w-full" />
              ))}
            </div>
          ) : list.length === 0 ? (
            <Empty className="border">
              <EmptyHeader>
                <EmptyMedia variant="icon">
                  <ArchiveIcon />
                </EmptyMedia>
                <EmptyTitle>R2 里还没有备份</EmptyTitle>
                <EmptyDescription>点「立即备份」，或开启自动备份。</EmptyDescription>
              </EmptyHeader>
            </Empty>
          ) : (
            <div className="overflow-hidden rounded-lg border">
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>备份时间</TableHead>
                    <TableHead className="text-right">大小</TableHead>
                    <TableHead className="hidden sm:table-cell">文件</TableHead>
                    <TableHead className="w-12">
                      <span className="sr-only">操作</span>
                    </TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {list.map((b) => (
                    <TableRow key={b.key}>
                      <TableCell title={formatRelative(b.last_modified)}>{formatDateTime(b.last_modified)}</TableCell>
                      <TableCell className="text-right tabular-nums">{formatBytes(b.size)}</TableCell>
                      <TableCell className="hidden max-w-60 truncate font-mono text-xs text-muted-foreground sm:table-cell">{b.key}</TableCell>
                      <TableCell>
                        <DropdownMenu>
                          <DropdownMenuTrigger
                            render={<Button variant="ghost" size="icon-sm" aria-label={`${formatDateTime(b.last_modified)} 的备份的更多操作`} />}
                          >
                            <MoreHorizontalIcon />
                          </DropdownMenuTrigger>
                          <DropdownMenuContent align="end" className="w-44">
                            <DropdownMenuItem variant="destructive" onClick={() => restore(b)}>
                              <HistoryIcon />
                              用这份还原
                            </DropdownMenuItem>
                          </DropdownMenuContent>
                        </DropdownMenu>
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </div>
          )}
        </CardContent>
      ) : null}
    </Card>
  )
}
