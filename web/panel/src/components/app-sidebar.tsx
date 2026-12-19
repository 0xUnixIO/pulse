import * as React from "react"
import { Link, useNavigate, useRouterState } from "@tanstack/react-router"
import {
  ActivityIcon,
  ChevronsUpDownIcon,
  GaugeIcon,
  GlobeIcon,
  LifeBuoyIcon,
  LogOutIcon,
  MegaphoneIcon,
  NetworkIcon,
  ReceiptTextIcon,
  ScrollTextIcon,
  ServerIcon,
  SettingsIcon,
  UsersIcon,
  UsersRoundIcon,
} from "lucide-react"

import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import {
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarGroup,
  SidebarGroupContent,
  SidebarGroupLabel,
  SidebarHeader,
  SidebarMenu,
  SidebarMenuBadge,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarRail,
  useSidebar,
} from "@/components/ui/sidebar"
import { ThemeRadioItems } from "@/components/theme-toggle"
import { api } from "@/lib/api"
import { clearToken } from "@/lib/auth"

export type NavItem = { to: string; label: string; icon: React.ComponentType }

export const NAV: { label: string; items: NavItem[] }[] = [
  { label: "概览", items: [{ to: "/panel/dashboard", label: "仪表盘", icon: GaugeIcon }] },
  {
    label: "用户",
    items: [
      { to: "/panel/users", label: "用户", icon: UsersIcon },
      { to: "/panel/user-groups", label: "用户组", icon: UsersRoundIcon },
      { to: "/panel/tickets", label: "工单", icon: LifeBuoyIcon },
    ],
  },
  {
    label: "线路",
    items: [
      { to: "/panel/nodes", label: "节点", icon: ServerIcon },
      { to: "/panel/inbounds", label: "入站", icon: NetworkIcon },
      { to: "/panel/domains", label: "域名", icon: GlobeIcon },
    ],
  },
  {
    label: "运营",
    items: [
      { to: "/panel/plans", label: "套餐与订单", icon: ReceiptTextIcon },
      { to: "/panel/announcements", label: "公告", icon: MegaphoneIcon },
    ],
  },
  {
    label: "系统",
    items: [
      { to: "/panel/audit", label: "访问记录", icon: ScrollTextIcon },
      { to: "/panel/settings", label: "设置", icon: SettingsIcon },
    ],
  },
]

export function findNav(path: string): NavItem | undefined {
  return NAV.flatMap((g) => g.items).find((i) => path === i.to || path.startsWith(i.to + "/"))
}

/** 工单页回复、关闭、重开后发出，侧边栏角标立即刷新。 */
export const TICKETS_CHANGED = "pulse:tickets-changed"

/** 待处理工单数，侧边栏角标用；每分钟刷新一次，工单有变化时立即刷新。 */
function useOpenTickets() {
  const [count, setCount] = React.useState(0)
  React.useEffect(() => {
    let alive = true
    const load = () =>
      api
        .get<{ open_tickets_count: number }>("/stats")
        .then((s) => alive && setCount(s.open_tickets_count))
        .catch(() => {})
    load()
    const t = setInterval(load, 60_000)
    window.addEventListener(TICKETS_CHANGED, load)
    return () => {
      alive = false
      clearInterval(t)
      window.removeEventListener(TICKETS_CHANGED, load)
    }
  }, [])
  return count
}

export function AppSidebar({ version, username }: { version?: string; username?: string }) {
  const path = useRouterState({ select: (s) => s.location.pathname })
  const navigate = useNavigate()
  const { isMobile, setOpenMobile } = useSidebar()
  const openTickets = useOpenTickets()

  async function logout() {
    try {
      await api.post("/auth/logout", {})
    } catch {
      // 令牌失效也照样清掉本地登录
    }
    clearToken()
    navigate({ to: "/panel/login" })
  }

  return (
    <Sidebar collapsible="icon">
      <SidebarHeader>
        <SidebarMenu>
          <SidebarMenuItem>
            <SidebarMenuButton size="lg" render={<Link to="/panel/dashboard" />}>
              <div className="flex aspect-square size-8 items-center justify-center rounded-lg bg-primary text-primary-foreground">
                <ActivityIcon className="size-4" />
              </div>
              <div className="grid flex-1 text-left text-sm leading-tight">
                <span className="truncate font-semibold">Pulse</span>
                <span className="truncate text-xs text-muted-foreground">管理后台</span>
              </div>
            </SidebarMenuButton>
          </SidebarMenuItem>
        </SidebarMenu>
      </SidebarHeader>

      <SidebarContent>
        {NAV.map((group) => (
          <SidebarGroup key={group.label}>
            <SidebarGroupLabel>{group.label}</SidebarGroupLabel>
            <SidebarGroupContent>
              <SidebarMenu>
                {group.items.map(({ to, label, icon: Icon }) => {
                  const active = path === to || path.startsWith(to + "/")
                  return (
                    <SidebarMenuItem key={to}>
                      <SidebarMenuButton
                        isActive={active}
                        tooltip={label}
                        render={<Link to={to} aria-current={active ? "page" : undefined} onClick={() => isMobile && setOpenMobile(false)} />}
                      >
                        <Icon />
                        <span>{label}</span>
                      </SidebarMenuButton>
                      {to === "/panel/tickets" && openTickets > 0 ? (
                        <SidebarMenuBadge aria-label={`${openTickets} 个待处理`}>{openTickets}</SidebarMenuBadge>
                      ) : null}
                    </SidebarMenuItem>
                  )
                })}
              </SidebarMenu>
            </SidebarGroupContent>
          </SidebarGroup>
        ))}
      </SidebarContent>

      <SidebarFooter>
        <SidebarMenu>
          <SidebarMenuItem>
            <DropdownMenu>
              <DropdownMenuTrigger
                render={<SidebarMenuButton size="lg" className="data-popup-open:bg-sidebar-accent data-popup-open:text-sidebar-accent-foreground" />}
              >
                <div className="flex aspect-square size-8 items-center justify-center rounded-lg bg-sidebar-accent text-sm font-medium uppercase">
                  {(username ?? "A").slice(0, 1)}
                </div>
                <div className="grid flex-1 text-left text-sm leading-tight">
                  <span className="truncate font-medium">{username ?? "管理员"}</span>
                  <span className="truncate text-xs text-muted-foreground">{version ? `版本 ${version}` : "管理员"}</span>
                </div>
                <ChevronsUpDownIcon className="ml-auto size-4" />
              </DropdownMenuTrigger>
              <DropdownMenuContent side={isMobile ? "bottom" : "right"} align="end" className="min-w-52">
                <DropdownMenuGroup>
                  <DropdownMenuLabel>外观</DropdownMenuLabel>
                  <ThemeRadioItems />
                </DropdownMenuGroup>
                <DropdownMenuSeparator />
                <DropdownMenuItem render={<Link to="/panel/settings" />}>
                  <SettingsIcon />
                  账户与设置
                </DropdownMenuItem>
                <DropdownMenuItem variant="destructive" onClick={logout}>
                  <LogOutIcon />
                  退出登录
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          </SidebarMenuItem>
        </SidebarMenu>
      </SidebarFooter>
      <SidebarRail />
    </Sidebar>
  )
}
