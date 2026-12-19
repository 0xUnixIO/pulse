import * as React from "react"
import { Link, Outlet, useRouterState } from "@tanstack/react-router"

import { AppSidebar, findNav } from "@/components/app-sidebar"
import {
  Breadcrumb,
  BreadcrumbItem,
  BreadcrumbLink,
  BreadcrumbList,
  BreadcrumbPage,
  BreadcrumbSeparator,
} from "@/components/ui/breadcrumb"
import { Separator } from "@/components/ui/separator"
import { SidebarInset, SidebarProvider, SidebarTrigger } from "@/components/ui/sidebar"
import { api } from "@/lib/api"

/** 不带侧边栏的页面：登录、初始化、用户自助页、商店。 */
function isStandalone(path: string) {
  return (
    path === "/panel/login" ||
    path === "/panel/setup" ||
    path === "/shop" ||
    path.startsWith("/shop/") ||
    path === "/user" ||
    path.startsWith("/user/")
  )
}

/** 页面可以把面包屑最后一级（如节点名）告诉布局。 */
const CrumbContext = React.createContext<(label: string | null) => void>(() => {})

export function useCrumb(label: string | null | undefined) {
  const set = React.useContext(CrumbContext)
  React.useEffect(() => {
    set(label ?? null)
    return () => set(null)
  }, [label, set])
}

export default function RootLayout() {
  const path = useRouterState({ select: (s) => s.location.pathname })
  const standalone = isStandalone(path)
  const nav = findNav(path)
  const [crumb, setCrumb] = React.useState<string | null>(null)
  const [info, setInfo] = React.useState<{ version?: string; username?: string }>({})

  React.useEffect(() => {
    document.title = [crumb, nav?.label, "Pulse"].filter(Boolean).join(" · ")
  }, [crumb, nav?.label])

  // 管理员接口只在后台页面调用：在自助页和商店调用会因 401 清掉管理员登录
  React.useEffect(() => {
    if (standalone || info.version) return
    Promise.all([
      api.get<{ version: string }>("/system/info").catch(() => null),
      api.get<{ username: string }>("/auth/me").catch(() => null),
    ]).then(([s, me]) => setInfo({ version: s?.version, username: me?.username }))
  }, [standalone, info.version])

  if (standalone) return <Outlet />

  return (
    <SidebarProvider>
      <AppSidebar version={info.version} username={info.username} />
      {/* min-w-0：宽表格在自己的容器里横向滚动，不把整页撑宽 */}
      <SidebarInset className="min-w-0">
        <header className="sticky top-0 z-10 flex h-14 shrink-0 items-center gap-2 border-b bg-background/95 px-4 backdrop-blur supports-backdrop-filter:bg-background/80">
          <SidebarTrigger className="-ml-1" aria-label="展开或收起侧边栏" />
          <Separator orientation="vertical" className="mr-2 data-vertical:h-4 data-vertical:self-center" />
          <Breadcrumb>
            <BreadcrumbList>
              {crumb && nav ? (
                <>
                  <BreadcrumbItem>
                    <BreadcrumbLink render={<Link to={nav.to} />}>{nav.label}</BreadcrumbLink>
                  </BreadcrumbItem>
                  <BreadcrumbSeparator />
                  <BreadcrumbItem>
                    <BreadcrumbPage>{crumb}</BreadcrumbPage>
                  </BreadcrumbItem>
                </>
              ) : (
                <BreadcrumbItem>
                  <BreadcrumbPage>{nav?.label ?? "Pulse"}</BreadcrumbPage>
                </BreadcrumbItem>
              )}
            </BreadcrumbList>
          </Breadcrumb>
        </header>
        <CrumbContext.Provider value={setCrumb}>
          <Outlet />
        </CrumbContext.Provider>
      </SidebarInset>
    </SidebarProvider>
  )
}
