import * as React from "react"

export type Resource<T> = {
  data: T | null
  error: Error | null
  loading: boolean
  /** 重新加载；保留旧数据直到新数据回来。 */
  reload: () => Promise<void>
  /** 本地改数据（乐观更新）。 */
  setData: (fn: (d: T | null) => T | null) => void
}

/** 读一份数据：key 变了就清空重读；后发的请求覆盖先发的。 */
export function useResource<T>(load: () => Promise<T>, key: string): Resource<T> {
  const [state, setState] = React.useState<{ data: T | null; error: Error | null; loading: boolean }>({ data: null, error: null, loading: true })
  const loadRef = React.useRef(load)
  loadRef.current = load
  const seq = React.useRef(0)

  const reload = React.useCallback(async () => {
    const id = ++seq.current
    setState((s) => ({ ...s, loading: true }))
    try {
      const data = await loadRef.current()
      if (id === seq.current) setState({ data, error: null, loading: false })
    } catch (e) {
      if (id === seq.current) setState((s) => ({ data: s.data, error: e instanceof Error ? e : new Error(String(e)), loading: false }))
    }
  }, [])

  React.useEffect(() => {
    setState({ data: null, error: null, loading: true })
    reload()
  }, [key, reload])

  const setData = React.useCallback((fn: (d: T | null) => T | null) => setState((s) => ({ ...s, data: fn(s.data) })), [])

  return { ...state, reload, setData }
}
