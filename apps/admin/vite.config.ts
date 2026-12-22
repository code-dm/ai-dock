import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  server: {
    port: 1430,
    strictPort: true,
    // 本机开发时转发到 cargo run -p aidock-server
    proxy: { "/admin/api": "http://127.0.0.1:8080", "/api": "http://127.0.0.1:8080" },
  },
  // Ant Design 本身就超过默认的 500 kB 提醒线；后台只有管理员使用，不拆分
  build: { chunkSizeWarningLimit: 1500 },
  test: {
    environment: "jsdom",
    setupFiles: "src/test-setup.ts",
    testTimeout: 20_000,
  },
});
