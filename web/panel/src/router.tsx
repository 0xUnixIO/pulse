import {
  createRouter,
  createRoute,
  createRootRoute,
  redirect,
  Navigate,
  lazyRouteComponent,
} from "@tanstack/react-router";
import { isAuthenticated } from "./lib/auth";
import { STATUS_FILTERS, type StatusFilter } from "./components/users/shared";

// 页面按需加载：用户自助页、商店不用下载后台的图表和编辑器
const DashboardPage = lazyRouteComponent(() => import("./routes/dashboard"));
const UsersPage = lazyRouteComponent(() => import("./routes/users"));
const NodesPage = lazyRouteComponent(() => import("./routes/nodes"));
const NodeDetailPage = lazyRouteComponent(() => import("./routes/node-detail"));
const InboundsPage = lazyRouteComponent(() => import("./routes/inbounds"));
const SettingsPage = lazyRouteComponent(() => import("./routes/settings"));
const ShopPage = lazyRouteComponent(() => import("./routes/shop"));
const ShopSuccessPage = lazyRouteComponent(() => import("./routes/shop-success"));
const UserPage = lazyRouteComponent(() => import("./routes/user"));
const UserLoginPage = lazyRouteComponent(() => import("./routes/user-login"));
const PlansPage = lazyRouteComponent(() => import("./routes/plans"));
const AnnouncementsPage = lazyRouteComponent(() => import("./routes/announcements"));
const TicketsPage = lazyRouteComponent(() => import("./routes/tickets"));
const DomainsPage = lazyRouteComponent(() => import("./routes/domains"));
const UserGroupsPage = lazyRouteComponent(() => import("./routes/user-groups"));
const AuditPage = lazyRouteComponent(() => import("./routes/audit"));

// 列表页的筛选放在网址里：刷新、后退、从仪表盘点进来都能保留
const str = (v: unknown) => (typeof v === "string" && v ? v : undefined);
import RootLayout from "./routes/root-layout";
import LoginPage from "./routes/login";
import SetupPage from "./routes/setup";

/* ── Auth guard ───────────────────────────────────────────────── */

function requireAuth() {
  if (!isAuthenticated()) {
    throw redirect({ to: "/panel/login" });
  }
}

/* ── Setup status helper ──────────────────────────────────────── */

async function fetchSetupStatus(): Promise<boolean> {
  try {
    const res = await fetch("/v1/auth/setup-status");
    const data = await res.json();
    return Boolean(data.needs_setup);
  } catch {
    return false;
  }
}

/* ── Root ─────────────────────────────────────────────────────── */

const rootRoute = createRootRoute({
  component: RootLayout,
  notFoundComponent: () => (
    <Navigate to={isAuthenticated() ? "/panel/dashboard" : "/panel/login"} />
  ),
});

/* ── Setup (standalone, no sidebar) ───────────────────────────── */

const setupRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/panel/setup",
  component: SetupPage,
  beforeLoad: async () => {
    const needsSetup = await fetchSetupStatus();
    // 若已有管理员，不需要 setup，跳转到 login
    if (!needsSetup) {
      throw redirect({ to: "/panel/login" });
    }
  },
});

/* ── Login (standalone, no sidebar) ───────────────────────────── */

const loginRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/panel/login",
  component: LoginPage,
  beforeLoad: async () => {
    // 若已登录，直接进 dashboard
    if (isAuthenticated()) {
      throw redirect({ to: "/panel/dashboard" });
    }
    // 若尚未初始化，跳转到 setup
    const needsSetup = await fetchSetupStatus();
    if (needsSetup) {
      throw redirect({ to: "/panel/setup" });
    }
  },
});

/* ── Index redirect ───────────────────────────────────────────── */

const indexRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/",
  beforeLoad: () => {
    throw redirect({ to: "/panel/dashboard" });
  },
});

const panelIndexRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/panel",
  beforeLoad: () => {
    throw redirect({ to: "/panel/dashboard" });
  },
});

/* ── App pages (rendered inside the sidebar layout) ───────────── */

const dashboardRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/panel/dashboard",
  component: DashboardPage,
  beforeLoad: requireAuth,
});

const usersRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/panel/users",
  validateSearch: (s: Record<string, unknown>): { status?: StatusFilter; q?: string } => {
    const status = STATUS_FILTERS.find((f) => f.value === s.status && f.value !== "all")?.value;
    return { ...(status ? { status } : {}), ...(str(s.q) ? { q: str(s.q) } : {}) };
  },
  component: UsersPage,
  beforeLoad: requireAuth,
});

const nodesRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/panel/nodes",
  component: NodesPage,
  beforeLoad: requireAuth,
});

const nodeDetailRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/panel/nodes/$nodeId",
  component: NodeDetailPage,
  beforeLoad: requireAuth,
});

const inboundsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/panel/inbounds",
  validateSearch: (s: Record<string, unknown>): { node?: string } => (str(s.node) ? { node: str(s.node) } : {}),
  component: InboundsPage,
  beforeLoad: requireAuth,
});

const settingsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/panel/settings",
  component: SettingsPage,
  beforeLoad: requireAuth,
});

const plansRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/panel/plans",
  component: PlansPage,
  beforeLoad: requireAuth,
});

const announcementsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/panel/announcements",
  component: AnnouncementsPage,
  beforeLoad: requireAuth,
});

const ticketsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/panel/tickets",
  validateSearch: (s: Record<string, unknown>): { id?: string } => (str(s.id) ? { id: str(s.id) } : {}),
  component: TicketsPage,
  beforeLoad: requireAuth,
});

const domainsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/panel/domains",
  component: DomainsPage,
  beforeLoad: requireAuth,
});

const userGroupsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/panel/user-groups",
  component: UserGroupsPage,
  beforeLoad: requireAuth,
});

const auditRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/panel/audit",
  component: AuditPage,
  beforeLoad: requireAuth,
});

/* ── Public pages (no auth required) ──────────────────────────── */

const shopRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/shop",
  component: ShopPage,
});

const shopSuccessRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/shop/success",
  component: ShopSuccessPage,
});

const userRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/user/$token",
  component: UserPage,
});

const userLoginRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/user",
  component: UserLoginPage,
});

/* ── Route tree & router ──────────────────────────────────────── */

const routeTree = rootRoute.addChildren([
  indexRoute,
  panelIndexRoute,
  setupRoute,
  loginRoute,
  dashboardRoute,
  usersRoute,
  nodesRoute,
  nodeDetailRoute,
  inboundsRoute,
  settingsRoute,
  plansRoute,
  announcementsRoute,
  ticketsRoute,
  domainsRoute,
  userGroupsRoute,
  auditRoute,
  shopRoute,
  shopSuccessRoute,
  userRoute,
  userLoginRoute,
]);

export const router = createRouter({
  routeTree,
  // 鼠标悬停在链接上就开始下载那个页面的代码，点进去时多半已经下载好
  defaultPreload: "intent",
  // 参数都是普通字符串，按原样读写。默认的解析会把纯数字的 ID 转成数字（超过 2^53 会丢精度），写回时还会加上 JSON 引号
  parseSearch: (s) => Object.fromEntries(new URLSearchParams(s)),
  stringifySearch: (o) => {
    const p = new URLSearchParams();
    for (const [k, v] of Object.entries(o)) if (v !== undefined && v !== null && v !== "") p.set(k, String(v));
    const s = p.toString();
    return s ? `?${s}` : "";
  },
});

/* ── Type registration ────────────────────────────────────────── */

declare module "@tanstack/react-router" {
  interface Register {
    router: typeof router;
  }
}
