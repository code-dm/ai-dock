import { invoke } from "@tauri-apps/api/core";

/** 与 src-tauri 中 `EnvironmentInfo` 对应。 */
export interface EnvironmentInfo {
  appVersion: string;
  osName: string;
  osVersion: string;
  platform: "macos" | "windows" | null;
  arch: "x64" | "arm64" | null;
}

export function getEnvironment(): Promise<EnvironmentInfo> {
  return invoke<EnvironmentInfo>("environment");
}
