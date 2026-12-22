import { isTauri } from "@tauri-apps/api/core";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import "./styles.css";

// 在浏览器里开发界面时使用模拟数据；正式构建不包含这段代码
const ready =
  import.meta.env.DEV && !isTauri()
    ? import("./mock").then((m) => void m.setup())
    : Promise.resolve();

void ready.then(() =>
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <App />
    </StrictMode>,
  ),
);
