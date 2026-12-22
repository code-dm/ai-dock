/** 管理接口的类型和请求封装。字段与 crates/aidock-server 保持一致。 */

export type Platform = "macos" | "windows";
export type Category = "chat" | "office" | "coding";
export type QrKind = "wecom" | "personal" | "group";
export type EventAction = "install" | "update" | "uninstall";

export interface Me {
  username: string;
  csrf_token: string;
}

export interface SupportInput {
  wechat: string | null;
  wechat_qr: string | null;
  phone: string | null;
  hours: string | null;
  wecom_url: string | null;
}
export type Support = SupportInput & { wechat_qr_url: string | null };

export interface GroupInput {
  name: string;
  number: string | null;
  platforms: Platform[];
  sort: number;
  qr: { kind: QrKind; image: string; expires_at: number | null } | null;
}
export type Group = GroupInput & {
  id: number;
  qr_image_url: string | null;
  qr_status: "ok" | "expiring" | "expired" | null;
};

export interface ToolInput {
  id: string;
  enabled: boolean;
  featured: boolean;
  category: Category | null;
}
export type Tool = ToolInput & { name: string | null; catalog_category: string | null };

export interface NewRelease {
  version: string;
  notes?: string;
  platforms: Record<string, { url: string; signature: string }>;
}
export interface Release extends Required<NewRelease> {
  id: number;
  published: boolean;
  rollout_percent: number;
  mandatory: boolean;
  created_at: number;
  published_at: string | null;
}
export type ReleasePatch = Partial<Pick<Release, "published" | "rollout_percent" | "mandatory">>;

export type Reminder =
  | { kind: "group-qr-expiring" | "group-qr-expired"; name: string; expires_at: number }
  | { kind: "catalog-expiring" | "catalog-expired"; expires_at: number }
  | { kind: "catalog-missing" };
export interface Overview {
  reminders: Reminder[];
  catalog: { version: number; expires_at: number } | null;
}

export interface Counts {
  success: number;
  failure: number;
  cancelled: number;
}
export interface Stats {
  total: Counts;
  tools: (Counts & { tool_id: string })[];
  failures: { tool_id: string; error_kind: string; platform: Platform; count: number }[];
  daily: (Counts & { day: string })[];
}

export interface AuditEntry {
  id: number;
  at: number;
  actor: string;
  action: string;
  detail: Record<string, unknown>;
}

export interface UploadedImage {
  id: string;
  url: string;
}

export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
  ) {
    super(message);
  }
}

/** 登录后由服务端返回，只放在内存里；修改类请求必须带上，防止其他网站冒用登录状态。 */
let csrfToken = "";
let onUnauthorized = () => {};

/** 登录失效时调用，用来回到登录页。 */
export function setUnauthorizedHandler(handler: () => void) {
  onUnauthorized = handler;
}

async function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = {};
  if (method !== "GET") headers["X-CSRF-Token"] = csrfToken;
  const raw = body instanceof Blob;
  if (body !== undefined && !raw) headers["Content-Type"] = "application/json";

  let res: Response;
  try {
    res = await fetch(`/admin/api${path}`, {
      method,
      headers,
      credentials: "same-origin",
      body: raw || body === undefined ? (body as Blob | undefined) : JSON.stringify(body),
    });
  } catch {
    throw new ApiError(0, "network", "连接不上服务器，请检查网络");
  }
  const text = await res.text();
  if (res.ok) return (text ? JSON.parse(text) : undefined) as T;

  let error = { error: "unknown", message: `请求失败（${res.status}）` };
  try {
    error = { ...error, ...JSON.parse(text) };
  } catch {
    // 反向代理返回的错误页不是 JSON
    if (res.status === 413) error.message = "文件太大";
  }
  if (res.status === 401 && error.error === "unauthorized") onUnauthorized();
  throw new ApiError(res.status, error.error, error.message);
}

const remember = (me: Me) => {
  csrfToken = me.csrf_token;
  return me;
};

export const api = {
  me: () => request<Me>("GET", "/me").then(remember),
  login: (username: string, password: string) =>
    request<Me>("POST", "/login", { username, password }).then(remember),
  logout: () => request<void>("POST", "/logout"),
  changePassword: (current: string, next: string) =>
    request<void>("POST", "/password", { current, new: next }),

  overview: () => request<Overview>("GET", "/overview"),
  stats: (days: number, action: EventAction) =>
    request<Stats>("GET", `/stats?days=${days}&action=${action}`),
  audit: (before?: number) =>
    request<AuditEntry[]>("GET", before === undefined ? "/audit" : `/audit?before=${before}`),

  support: () => request<Support>("GET", "/support"),
  saveSupport: (input: SupportInput) => request<Support>("PUT", "/support", input),
  uploadImage: (file: Blob) => request<UploadedImage>("POST", "/images", file),

  groups: () => request<Group[]>("GET", "/groups"),
  saveGroup: (id: number | null, input: GroupInput) =>
    id === null
      ? request<unknown>("POST", "/groups", input)
      : request<unknown>("PUT", `/groups/${id}`, input),
  deleteGroup: (id: number) => request<void>("DELETE", `/groups/${id}`),

  tools: () => request<Tool[]>("GET", "/tools"),
  saveTools: (tools: ToolInput[]) => request<void>("PUT", "/tools", tools),

  releases: () => request<Release[]>("GET", "/releases"),
  createRelease: (release: NewRelease) => request<Release>("POST", "/releases", release),
  updateRelease: (id: number, patch: ReleasePatch) =>
    request<Release>("PATCH", `/releases/${id}`, patch),
  deleteRelease: (id: number) => request<void>("DELETE", `/releases/${id}`),
};
