import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";

// Tauri 期望固定端口；TAURI_DEV_HOST 用于真机调试。
const host = process.env.TAURI_DEV_HOST;

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host ? { protocol: "ws", host, port: 1421 } : undefined,
    // 工具图标在仓库根目录的 recipes/icons
    fs: { allow: [".", "../../recipes/icons"] },
    watch: { ignored: ["**/src-tauri/**"] },
  },
  build: {
    // macOS 11 自带的 WebKit 对应 Safari 14
    target: ["es2021", "safari14"],
  },
  test: {
    environment: "jsdom",
    testTimeout: 20_000,
  },
});
