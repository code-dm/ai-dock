import { invoke } from "@tauri-apps/api/core";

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
}

export const getEnvironment = () => invoke<EnvironmentInfo>("environment");
export const getCliStatus = () => invoke<CliStatus>("cli_status");
/** 返回 aidock 入口文件路径 */
export const installCli = () => invoke<string>("install_cli");
/** 未启用自动更新（开发版）或已是最新时返回 null */
export const checkUpdate = () => invoke<UpdateInfo | null>("check_update");
/** 成功后应用会自动重启 */
export const installUpdate = () => invoke<void>("install_update");
