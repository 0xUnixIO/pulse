import * as React from "react"

// 深浅色。页面渲染前由 public/theme.js 先按同样的规则套上，这里接管之后的切换和跟随系统。
export type Theme = "light" | "dark" | "system"
const KEY = "pulse-theme"
const DARK = "(prefers-color-scheme: dark)"

const ThemeContext = React.createContext<{ theme: Theme; setTheme: (t: Theme) => void }>({ theme: "system", setTheme: () => {} })

function stored(): Theme {
  try {
    const t = localStorage.getItem(KEY)
    return t === "light" || t === "dark" ? t : "system"
  } catch {
    return "system"
  }
}

function apply(theme: Theme) {
  const resolved = theme === "system" ? (matchMedia(DARK).matches ? "dark" : "light") : theme
  const root = document.documentElement
  // 切换瞬间关掉过渡，免得各处颜色一起慢慢变
  const pause = document.createElement("style")
  pause.textContent = "*,*::before,*::after{transition:none!important}"
  document.head.appendChild(pause)
  root.classList.remove("light", "dark")
  root.classList.add(resolved)
  root.style.colorScheme = resolved
  void getComputedStyle(root).opacity
  requestAnimationFrame(() => pause.remove())
}

export function ThemeProvider({ children }: { children: React.ReactNode }) {
  const [theme, setThemeState] = React.useState<Theme>(stored)

  React.useEffect(() => {
    apply(theme)
    if (theme !== "system") return
    const mq = matchMedia(DARK)
    const onChange = () => apply("system")
    mq.addEventListener("change", onChange)
    return () => mq.removeEventListener("change", onChange)
  }, [theme])

  // 别的标签页改了主题，这里跟着变
  React.useEffect(() => {
    const onStorage = (e: StorageEvent) => e.key === KEY && setThemeState(stored())
    window.addEventListener("storage", onStorage)
    return () => window.removeEventListener("storage", onStorage)
  }, [])

  const setTheme = React.useCallback((t: Theme) => {
    try {
      if (t === "system") localStorage.removeItem(KEY)
      else localStorage.setItem(KEY, t)
    } catch {}
    setThemeState(t)
  }, [])

  const value = React.useMemo(() => ({ theme, setTheme }), [theme, setTheme])
  return <ThemeContext value={value}>{children}</ThemeContext>
}

export const useTheme = () => React.use(ThemeContext)
