import { getToken, clearToken } from "./auth";

const BASE = "/v1";

export class AuthError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "AuthError";
  }
}

async function request<T>(path: string, opts?: RequestInit): Promise<T> {
  const token = getToken();
  const headers: Record<string, string> = {
    "Content-Type": "application/json",
  };
  if (token) {
    headers["Authorization"] = `Bearer ${token}`;
  }

  const res = await fetch(`${BASE}${path}`, { ...opts, headers });

  // Auth redirect or 401 (but not the login endpoint itself)
  const isLoginEndpoint = path === "/auth/login";
  if (!isLoginEndpoint && (res.redirected || res.status === 401)) {
    clearToken();
    throw new AuthError("未登录，请先登录");
  }

  const ct = res.headers.get("content-type") ?? "";

  if (!res.ok) {
    if (ct.includes("application/json")) {
      const body = await res.json().catch(() => ({}));
      throw new Error(body.error ?? body.detail ?? `HTTP ${res.status}`);
    }
    // 非 JSON（如 Cloudflare 拦截了 5xx 并替换成 HTML），尝试提取纯文本
    const text = await res.text().catch(() => "");
    const plain = text.replace(/<[^>]*>/g, " ").replace(/\s+/g, " ").trim().slice(0, 120);
    throw new Error(plain || `HTTP ${res.status}`);
  }

  if (!ct.includes("application/json")) {
    throw new Error("服务端返回非 JSON 响应");
  }

  return res.json() as Promise<T>;
}

export const api = {
  get: <T>(path: string) => request<T>(path),
  post: <T>(path: string, body: unknown) =>
    request<T>(path, { method: "POST", body: JSON.stringify(body) }),
  put: <T>(path: string, body: unknown) =>
    request<T>(path, { method: "PUT", body: JSON.stringify(body) }),
  del: <T>(path: string) => request<T>(path, { method: "DELETE" }),
};
