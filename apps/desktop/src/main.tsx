import { isTauri } from "@tauri-apps/api/core";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import "./styles.css";

// 在浏览器里开发界面时使用模拟数据；正式构建不包含这段代码
const ready =
  import.meta.env.DEV && !isTauri()
    ? import("./mock").then((m) => {
        const mock = m.setup();
        // 打开 /?first 可以看第一次启动时的询问
        if (location.search === "?first") mock.privacy.stats = null;
      })
    : Promise.resolve();

void ready.then(() =>
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <App />
    </StrictMode>,
  ),
);
