import { Channel, invoke } from "@tauri-apps/api/core";

/** 与 src-tauri 中 `EnvironmentInfo` 对应。 */
export interface EnvironmentInfo {
  appVersion: string;
  osName: string;
  osVersion: string;
  platform: "macos" | "windows" | null;
  arch: "x64" | "arm64" | null;
}

export interface CliStatus {
  /** ~/.aidock/bin 中已有 aidock 入口 */
  installed: boolean;
  /** 应用内置了 aidock 命令（开发模式下通常没有） */
  bundled: boolean;
}

export interface UpdateInfo {
  version: string;
  notes: string | null;
  /** 旧版本有严重问题，需要尽快更新 */
  mandatory: boolean;
}

export type Category = "chat" | "office" | "coding";

export type ToolStatus =
  | { state: "unsupported" }
  | { state: "not-installed" }
  | { state: "installed"; version: string | null }
  | { state: "unknown" };

export interface Tool {
  id: string;
  name: string;
  description: string;
  category: Category;
  homepage: string;
  notes: string | null;
  /** 命令行工具的命令名；桌面应用为 null */
  command: string | null;
  status: ToolStatus;
  /** 由 AIDock 安装，可以更新和卸载 */
  managed: boolean;
  /** 放在推荐位 */
  featured: boolean;
}

/** 与 aidock-types 的 `PublicConfig` 对应，只含本页用到的部分。没有填写的项不返回。 */
export interface Contact {
  support: {
    wechat?: string;
    wechat_qr_url?: string;
    phone?: string;
    hours?: string;
    wecom_url?: string;
  };
  groups: Group[];
}

export interface Group {
  name: string;
  number?: string;
  qr?: { kind: string; image_url: string; expires_at?: number };
}

export interface Privacy {
  /** 有没有统计功能；没有时不需要询问 */
  available: boolean;
  /** null 表示还没有问过 */
  stats: boolean | null;
}

export type Step =
  | "check-dependencies"
  | "prepare-git"
  | "prepare-node"
  | "download"
  | "verify"
  | "install-app"
  | "install-package"
  | "configure"
  | "remove-package";

export type EngineEvent =
  | { kind: "step"; step: Step }
  | { kind: "download"; what: string; downloaded: number; total: number | null }
  | { kind: "warning"; message: string };

export interface Installed {
  version: string | null;
  commands: string[];
  path_changed: boolean;
}

export interface Plan {
  version: string | null;
  size: number | null;
  need: number | null;
  free: number | null;
}

export interface ErrorInfo {
  kind: "cancelled" | "running" | "wont-quit" | "network" | "space" | "busy" | "other";
  message: string;
  detail: string | null;
}

export interface Check {
  name: string;
  level: "ok" | "info" | "warn" | "fail";
  detail: string;
  advice: string | null;
  /** AIDock 可以代为修复 */
  fix: "appx-services" | null;
}

export interface Diagnosis {
  checks: Check[];
  report: string;
}

export interface Storage {
  cache: number;
  runtime: number;
  runtime_in_use: boolean;
}

/** 后端返回的错误可能是 ErrorInfo，也可能是框架抛出的字符串。 */
export function toError(e: unknown): ErrorInfo {
  if (typeof e === "object" && e !== null && "message" in e && "kind" in e) return e as ErrorInfo;
  return { kind: "other", message: e instanceof Error ? e.message : String(e), detail: null };
}

function withEvents<T>(cmd: string, id: string, on: (e: EngineEvent) => void) {
  const onEvent = new Channel<EngineEvent>();
  onEvent.onmessage = on;
  return invoke<T>(cmd, { id, onEvent });
}

export const getEnvironment = () => invoke<EnvironmentInfo>("environment");
export const getCliStatus = () => invoke<CliStatus>("cli_status");
/** 返回 aidock 入口文件路径 */
export const installCli = () => invoke<string>("install_cli");
/** 已是最新时返回 null；开发版没有启用自动更新，会报错 */
export const checkUpdate = () => invoke<UpdateInfo | null>("check_update");
/** 成功后应用会自动重启 */
export const installUpdate = () => invoke<void>("install_update");
export const quit = () => invoke<void>("quit");

export const listTools = () => invoke<Tool[]>("list_tools");
export const getPlan = (id: string) => invoke<Plan>("plan", { id });
export const install = (id: string, on: (e: EngineEvent) => void) =>
  withEvents<Installed>("install", id, on);
export const uninstall = (id: string, on: (e: EngineEvent) => void) =>
  withEvents<void>("uninstall", id, on);
/** 返回 false 表示已经开始安装，不能取消 */
export const cancel = () => invoke<boolean>("cancel");
export const openTool = (id: string) => invoke<void>("open_tool", { id });
/** 退出正在运行的应用；它不肯退出时报错（wont-quit），用户确认后可以用 force 强行结束 */
export const quitTool = (id: string, force: boolean) => invoke<void>("quit_tool", { id, force });
export const openHomepage = (id: string) => invoke<void>("open_homepage", { id });
export const diagnose = () => invoke<Diagnosis>("diagnose");
/** 返回给用户看的结果 */
export const fix = (what: NonNullable<Check["fix"]>) => invoke<string>("fix", { what });
/** 从来没有拿到过后台配置时返回 null */
export const getContact = () => invoke<Contact | null>("contact");
export const openSupport = () => invoke<void>("open_support");
export const getPrivacy = () => invoke<Privacy>("privacy");
export const setStats = (allow: boolean) => invoke<void>("set_stats", { allow });
export const getStorage = () => invoke<Storage>("storage");
export const cleanup = () => invoke<Storage>("cleanup");
