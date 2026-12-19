import * as React from "react"
import { Link } from "@tanstack/react-router"
import { ArrowRightIcon, DownloadIcon } from "lucide-react"
import { toast } from "sonner"

import { useConfirm } from "@/components/confirm"
import { LoadError } from "@/components/load-error"
import { StatusBadge } from "@/components/status-badge"
import { Button } from "@/components/ui/button"
import { Card, CardAction, CardContent, CardDescription, CardFooter, CardHeader, CardTitle } from "@/components/ui/card"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"

import { SecretField } from "./secret-field"
import { errorMessage, useLoad } from "./use-load"

function CardSkeleton() {
  return (
    <CardContent>
      <Skeleton className="h-8 w-full" />
    </CardContent>
  )
}

/**
 * 只有一个密钥的设置卡片：已设置时可更换、移除；没设置时直接输入。
 * 后端约定：PUT 原样传回打码值表示不改，传空串表示清除。
 */
function useSingleSecret(path: string, onAuthError: (e: unknown) => boolean) {
  const [value, setValue] = React.useState("")
  const [editing, setEditing] = React.useState(false)
  const [error, setError] = React.useState<string | null>(null)
  const [saving, setSaving] = React.useState(false)

  async function save(body: Record<string, string>, done: string) {
    setSaving(true)
    try {
      await api.put(path, body)
      toast.success(done)
      setValue("")
      setEditing(false)
      return true
    } catch (e) {
      if (!onAuthError(e)) toast.error(errorMessage(e, "保存失败"))
      return false
    } finally {
      setSaving(false)
    }
  }

  return { value, setValue, editing, setEditing, error, setError, saving, save }
}

/** 全局 Cloudflare 令牌在「域名」页设置，这里只指个路。 */
export function CloudflareNote() {
  return (
    <Card size="sm">
      <CardHeader>
        <CardTitle>Cloudflare</CardTitle>
        <CardDescription>Cloudflare 令牌（管理 DNS、给节点申请证书）在「域名」页设置。</CardDescription>
        <CardAction>
          <Button variant="outline" size="sm" nativeButton={false} render={<Link to="/panel/domains" />}>
            去域名页
            <ArrowRightIcon data-icon="inline-end" />
          </Button>
        </CardAction>
      </CardHeader>
    </Card>
  )
}

type MaxmindStatus = { has_key: boolean; key: string; db_ready: boolean }

/** 下载在后台进行，接口只说"开始了"；没就绪的库就绪前一直轮询，最多等 2 分钟。 */
const POLL_EVERY = 3000
const POLL_FOR = 120_000

export function MaxmindCard() {
  const onAuthError = useAuthErrorHandler()
  const confirm = useConfirm()
  const mm = useLoad<MaxmindStatus>("/settings/maxmind")
  const s = useSingleSecret("/settings/maxmind", onAuthError)
  const [downloading, setDownloading] = React.useState(false)
  const timer = React.useRef<number | undefined>(undefined)
  const data = mm.data
  const open = !!data && (!data.has_key || s.editing)

  React.useEffect(() => () => window.clearTimeout(timer.current), [])

  async function download() {
    setDownloading(true)
    try {
      await api.post("/system/geoip/download", {})
    } catch (e) {
      setDownloading(false)
      if (!onAuthError(e)) toast.error(errorMessage(e, "下载失败"))
      return
    }
    if (data?.db_ready) {
      // 已有库时看不出新库什么时候换上，不轮询
      setDownloading(false)
      toast.success("已开始更新，下载完会自动换上新库")
      return
    }
    toast.info("正在下载 GeoIP 数据库…")
    const until = Date.now() + POLL_FOR
    const tick = async () => {
      const r = await mm.reload()
      if (r?.db_ready) {
        setDownloading(false)
        toast.success("GeoIP 数据库已就绪")
      } else if (Date.now() > until) {
        setDownloading(false)
        toast.error("下载没有完成：检查 License Key 是否正确，稍后再试")
      } else {
        timer.current = window.setTimeout(tick, POLL_EVERY)
      }
    }
    timer.current = window.setTimeout(tick, POLL_EVERY)
  }

  async function submit(e: React.FormEvent) {
    e.preventDefault()
    const v = s.value.trim()
    if (!v) {
      s.setError("请填写 License Key")
      document.getElementById("maxmind-key")?.focus()
      return
    }
    if (await s.save({ key: v }, "已保存 License Key")) {
      await mm.reload()
      // 换了 Key 就顺手下载，不用再点一次
      await download()
    }
  }

  function remove() {
    confirm({
      title: "移除 MaxMind License Key？",
      description: "已下载的数据库照常可用，但不会再每周自动更新。",
      confirmText: "移除 Key",
      destructive: true,
      onConfirm: async () => {
        await api.put("/settings/maxmind", { key: "" })
        toast.success("已移除 License Key")
        await mm.reload()
      },
    })
  }

  const status = !data
    ? null
    : downloading
      ? { tone: "info" as const, text: "正在下载" }
      : data.db_ready
        ? { tone: "success" as const, text: "数据库已就绪" }
        : data.has_key
          ? { tone: "warning" as const, text: "数据库未下载" }
          : { tone: "muted" as const, text: "未设置" }

  return (
    <Card>
      <CardHeader>
        <CardTitle>MaxMind GeoIP</CardTitle>
        <CardDescription>查节点 IP 的国家、地区和运营商（GeoLite2，免费注册 MaxMind 获取 License Key）。设置后每周自动更新数据库。</CardDescription>
        {status ? (
          <CardAction>
            <StatusBadge tone={status.tone}>{status.text}</StatusBadge>
          </CardAction>
        ) : null}
      </CardHeader>
      {mm.error && !data ? (
        <CardContent>
          <LoadError message={mm.error} onRetry={mm.reload} />
        </CardContent>
      ) : !data ? (
        <CardSkeleton />
      ) : (
        <form onSubmit={submit} noValidate aria-label="MaxMind License Key" className="flex flex-col gap-4">
          <CardContent>
            <SecretField
              id="maxmind-key"
              label="License Key"
              masked={data.key}
              value={s.value}
              onChange={(v) => {
                s.setValue(v)
                s.setError(null)
              }}
              editing={s.editing}
              onEditingChange={s.setEditing}
              description={open ? "保存后会立即下载数据库。" : undefined}
              error={s.error}
              onRemove={remove}
            />
          </CardContent>
          {open || data.has_key ? (
            <CardFooter className="justify-end gap-2">
              {data.has_key && !s.editing ? (
                <Button type="button" variant="outline" disabled={downloading} onClick={download}>
                  {downloading ? <Spinner data-icon="inline-start" /> : <DownloadIcon data-icon="inline-start" />}
                  {data.db_ready ? "立即更新数据库" : "下载数据库"}
                </Button>
              ) : null}
              {open ? (
                <Button type="submit" disabled={s.saving || downloading}>
                  {s.saving ? <Spinner data-icon="inline-start" /> : null}
                  保存并下载
                </Button>
              ) : null}
            </CardFooter>
          ) : null}
        </form>
      )}
    </Card>
  )
}
