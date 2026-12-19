import * as React from "react"
import { useLocation, useNavigate } from "@tanstack/react-router"

import { useAuthErrorHandler } from "@/hooks/useAuthErrorHandler"
import { api } from "@/lib/api"

export function errorMessage(e: unknown, fallback: string): string {
  return e instanceof Error && e.message ? e.message : fallback
}

/**
 * 读一个接口：data 为 null 表示还没加载到；error 只在加载失败时有值。
 * 登录失效时跳到登录页，不显示错误。
 */
export function useLoad<T>(path: string) {
  const onAuthError = useAuthErrorHandler()
  const [data, setData] = React.useState<T | null>(null)
  const [error, setError] = React.useState<string | null>(null)

  const reload = React.useCallback(async () => {
    try {
      const r = await api.get<T>(path)
      setData(r)
      setError(null)
      return r
    } catch (e) {
      if (!onAuthError(e)) setError(errorMessage(e, "加载失败"))
      return null
    }
  }, [path, onAuthError])

  React.useEffect(() => {
    reload()
  }, [reload])

  return { data, error, reload, setData }
}

/** 页内标签页记在地址的 # 里：刷新后停在原处，也能直接链接到某个标签。 */
export function useHashTab<T extends string>(tabs: readonly T[], fallback: T) {
  const navigate = useNavigate()
  const hash = useLocation().hash as T
  const tab = tabs.includes(hash) ? hash : fallback
  const change = React.useCallback(
    (v: T) => navigate({ to: ".", hash: v, replace: true, resetScroll: false, hashScrollIntoView: false }),
    [navigate],
  )
  return [tab, change] as const
}
