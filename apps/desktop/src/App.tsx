import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  checkUpdate,
  getEnvironment,
  installUpdate,
  listTools,
  quit,
  toError,
  type EnvironmentInfo,
  type ErrorInfo,
  type Tool,
  type UpdateInfo,
} from "./api";
import { DoctorPage } from "./pages/Doctor";
import { HelpPage } from "./pages/Help";
import { SettingsPage } from "./pages/Settings";
import { ToolsPage } from "./pages/Tools";
import { StatsPrompt } from "./privacy";
import { TaskQueue, useBusy } from "./tasks";
import { Dialog, ErrorText, Icon, type IconName } from "./ui";

const PAGES = [
  { id: "tools", title: "工具" },
  { id: "doctor", title: "诊断" },
  { id: "help", title: "帮助" },
  { id: "settings", title: "设置" },
] as const satisfies readonly { id: IconName; title: string }[];

/** macOS 上隐藏了系统标题栏，窗口按钮直接浮在侧栏上方，界面要自己留出位置和拖动区域 */
const OVERLAY_TITLE = navigator.userAgent.includes("Macintosh");

type PageId = (typeof PAGES)[number]["id"];

export default function App() {
  const [page, setPage] = useState<PageId>("tools");
  const [env, setEnv] = useState<EnvironmentInfo | null>(null);
  const [tools, setTools] = useState<Tool[] | null>(null);
  const [error, setError] = useState<ErrorInfo | null>(null);

  const reload = useCallback(async () => {
    try {
      setTools(await listTools());
      setError(null);
    } catch (e) {
      setError(toError(e));
    }
  }, []);
  // 队列放在最外层：切换页面不影响正在进行的安装
  const [queue] = useState(() => new TaskQueue(reload));
  const busy = useBusy(queue);

  useEffect(() => {
    getEnvironment().then(setEnv, () => {});
    void reload();
  }, [reload]);

  // 后台改了工具的显示方式；正在安装时不刷新，装完会刷新
  useEffect(() => {
    const off = listen("config-changed", () => {
      if (!queue.busy()) void reload();
    });
    return () => void off.then((f) => f());
  }, [queue, reload]);

  // 从别处回到 AIDock 时刷新，用户可能刚手动装好或卸载了什么
  const last = useRef(Date.now());
  useEffect(() => {
    const onFocus = () => {
      if (queue.busy() || Date.now() - last.current < 10_000) return;
      last.current = Date.now();
      void reload();
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [queue, reload]);

  return (
    <div className={OVERLAY_TITLE ? "app overlay-title" : "app"}>
      {OVERLAY_TITLE && <div className="titlebar" data-tauri-drag-region />}
      <nav className="side" aria-label="主导航" data-tauri-drag-region>
        <div className="brand" data-tauri-drag-region>
          <svg className="mark" viewBox="162 137 924 924" aria-hidden="true">
            <path d="M315.5 570Q489.5 358.5 683 147A24.5 24.5 0 0 1 722 157L659 468C641.8 554 573 612.5 495 612.5H334A25 25 0 0 1 315.5 570ZM921.5 568.5A27 27 0 0 1 936 606.5L537.5 1059.5A22 22 0 0 1 501 1044.5L573.5 706.5C587.4 641.5 651 568.5 740.5 568.5Z" />
          </svg>
          AIDock
        </div>
        {PAGES.map((p) => (
          <button
            key={p.id}
            className="nav"
            aria-current={page === p.id ? "page" : undefined}
            onClick={() => setPage(p.id)}
          >
            <Icon name={p.id} />
            {p.title}
          </button>
        ))}
      </nav>
      <main key={page}>
        <UpdateBanner busy={busy} />
        {page === "tools" && (
          <ToolsPage
            tools={tools}
            error={error}
            queue={queue}
            isMac={env?.platform === "macos"}
            onReload={() => void reload()}
          />
        )}
        {page === "doctor" && <DoctorPage />}
        {page === "help" && <HelpPage />}
        {page === "settings" && <SettingsPage env={env} busy={busy} />}
      </main>
      <StatsPrompt />
      <CloseGuard />
    </div>
  );
}

/** 有新版本时显示；开发版不启用自动更新，什么也不显示。 */
function UpdateBanner({ busy }: { busy: boolean }) {
  const [update, setUpdate] = useState<UpdateInfo | null>(null);
  const [installing, setInstalling] = useState(false);
  const [error, setError] = useState<ErrorInfo | null>(null);

  useEffect(() => {
    // 检查失败不打扰用户（比如离线），下次启动再查
    checkUpdate().then(setUpdate, () => {});
  }, []);

  if (!update) return null;

  const onInstall = () => {
    setInstalling(true);
    setError(null);
    installUpdate().catch((e) => {
      setInstalling(false);
      setError(toError(e));
    });
  };

  return (
    <section className={update.mandatory ? "panel banner urgent" : "panel banner"}>
      <div>
        <strong>
          {update.mandatory
            ? `请尽快更新 AIDock 到 ${update.version}`
            : `AIDock 有新版本 ${update.version}`}
        </strong>
        {update.mandatory && <p>当前版本有严重问题，继续使用可能装不好工具。</p>}
        {update.notes && <p className="muted">{update.notes}</p>}
        {error && <ErrorText error={error} />}
      </div>
      <button onClick={onInstall} disabled={installing || busy}>
        {installing ? "正在更新…" : "更新并重启"}
      </button>
    </section>
  );
}

/** 安装过程中关闭窗口时先确认。 */
function CloseGuard() {
  const [open, setOpen] = useState(false);
  useEffect(() => {
    const off = listen("close-requested", () => setOpen(true));
    return () => void off.then((f) => f());
  }, []);
  if (!open) return null;
  return (
    <Dialog
      title="正在安装，确定要退出吗？"
      onClose={() => setOpen(false)}
      actions={
        <>
          <button className="danger" onClick={() => void quit()}>
            仍然退出
          </button>
          <button onClick={() => setOpen(false)}>继续安装</button>
        </>
      }
    >
      <p>现在退出，工具可能装不完整，需要重新安装。</p>
    </Dialog>
  );
}
