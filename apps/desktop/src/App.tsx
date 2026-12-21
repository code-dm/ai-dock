import { useEffect, useState } from "react";
import {
  checkUpdate,
  getCliStatus,
  getEnvironment,
  installCli,
  installUpdate,
  type CliStatus,
  type EnvironmentInfo,
  type UpdateInfo,
} from "./api";

const PLATFORM_NAMES = { macos: "macOS", windows: "Windows" } as const;

export default function App() {
  const [env, setEnv] = useState<EnvironmentInfo | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    getEnvironment().then(setEnv, (e) => setError(String(e)));
  }, []);

  return (
    <main className="page">
      <header>
        <h1>AIDock</h1>
        <p className="subtitle">AI 工具安装助手</p>
      </header>

      <UpdateBanner />

      <section className="card">
        <h2>本机环境</h2>
        {error && <p className="error">读取环境信息失败：{error}</p>}
        {!env && !error && <p>正在检测…</p>}
        {env && (
          <dl>
            <dt>系统</dt>
            <dd>
              {env.osName} {env.osVersion}
            </dd>
            <dt>平台</dt>
            <dd>{env.platform ? PLATFORM_NAMES[env.platform] : "不支持"}</dd>
            <dt>架构</dt>
            <dd>{env.arch ?? "不支持"}</dd>
            <dt>AIDock 版本</dt>
            <dd>{env.appVersion}</dd>
          </dl>
        )}
      </section>

      <CliCard />

      <p className="hint">工具列表与一键安装将在后续版本提供。</p>
    </main>
  );
}

/** 有新版本时显示；开发版不启用自动更新，什么也不显示。 */
function UpdateBanner() {
  const [update, setUpdate] = useState<UpdateInfo | null>(null);
  const [state, setState] = useState<"idle" | "installing" | "error">("idle");
  const [message, setMessage] = useState("");

  useEffect(() => {
    // 检查失败不打扰用户（比如离线），下次启动再查
    checkUpdate().then(setUpdate, () => {});
  }, []);

  if (!update) return null;

  const onInstall = () => {
    setState("installing");
    installUpdate().catch((e) => {
      setState("error");
      setMessage(String(e));
    });
  };

  return (
    <section className="card banner">
      <div>
        <strong>发现新版本 {update.version}</strong>
        {update.notes && <p className="notes">{update.notes}</p>}
        {state === "error" && <p className="error">更新失败：{message}</p>}
      </div>
      <button onClick={onInstall} disabled={state === "installing"}>
        {state === "installing" ? "正在更新…" : "立即更新"}
      </button>
    </section>
  );
}

/** 首次启动时提供“安装命令行工具”：手动拖拽安装的用户 PATH 里没有 aidock。 */
function CliCard() {
  const [status, setStatus] = useState<CliStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<{ ok: boolean; text: string } | null>(null);

  useEffect(() => {
    getCliStatus().then(setStatus, () => {});
  }, []);

  if (!status || !status.bundled) return null;

  const onInstall = async () => {
    setBusy(true);
    try {
      const entry = await installCli();
      setStatus({ ...status, installed: true });
      setMessage({ ok: true, text: `已安装到 ${entry}，重新打开终端后即可使用 aidock 命令。` });
    } catch (e) {
      setMessage({ ok: false, text: `安装失败：${String(e)}` });
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="card banner">
      <div>
        <strong>命令行工具</strong>
        <p className="notes">
          {status.installed
            ? "已安装。客服远程指导时，可以在终端中运行 aidock doctor。"
            : "安装后可以在终端中使用 aidock 命令，方便客服远程协助。"}
        </p>
        {message && <p className={message.ok ? "ok" : "error"}>{message.text}</p>}
      </div>
      {!status.installed && (
        <button onClick={onInstall} disabled={busy}>
          {busy ? "正在安装…" : "安装命令行工具"}
        </button>
      )}
    </section>
  );
}
