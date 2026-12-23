import { useEffect, useState } from "react";
import {
  cleanup,
  getCliStatus,
  getStorage,
  installCli,
  toError,
  type CliStatus,
  type EnvironmentInfo,
  type ErrorInfo,
  type Storage,
} from "../api";
import { formatSize } from "../format";
import { PrivacyPanel } from "../privacy";
import { ErrorText } from "../ui";
import { UpdateCheck, type Updater } from "../update";

export function SettingsPage(props: { env: EnvironmentInfo | null; busy: boolean; updater: Updater }) {
  const { env, busy, updater } = props;
  return (
    <>
      <header className="page-head">
        <h1>设置</h1>
      </header>
      <StoragePanel busy={busy} />
      <CliPanel />
      <PrivacyPanel />
      <section className="panel" aria-label="关于 AIDock">
        <h2>关于 AIDock</h2>
        <p>AIDock 协助你安装 AI 工具。各工具由其开发公司提供，使用时请遵守它们的条款。</p>
        {env && (
          <p className="muted selectable">
            版本 {env.appVersion}，{env.osName} {env.osVersion}（{env.arch ?? "未知架构"}）
          </p>
        )}
        <UpdateCheck updater={updater} busy={busy} />
      </section>
    </>
  );
}

function StoragePanel({ busy }: { busy: boolean }) {
  const [data, setData] = useState<Storage | null>(null);
  const [error, setError] = useState<ErrorInfo | null>(null);
  const [state, setState] = useState<"idle" | "cleaning" | "done">("idle");

  useEffect(() => {
    getStorage().then(setData, (e) => setError(toError(e)));
  }, []);

  const free = data ? data.cache + (data.runtime_in_use ? 0 : data.runtime) : 0;
  const onClean = async () => {
    setState("cleaning");
    setError(null);
    try {
      setData(await cleanup());
      setState("done");
    } catch (e) {
      setError(toError(e));
      setState("idle");
    }
  };

  return (
    <section className="panel">
      <h2>清理空间</h2>
      <dl>
        <dt>下载缓存</dt>
        <dd className="num">{data ? formatSize(data.cache) : "正在统计…"}</dd>
        <dt>运行环境</dt>
        <dd className="num">
          {data ? formatSize(data.runtime) : "正在统计…"}
          {data?.runtime_in_use && data.runtime > 0 && (
            <span className="muted">（命令行工具正在使用，不会清理）</span>
          )}
        </dd>
      </dl>
      {error && <ErrorText error={error} />}
      <div className="row start">
        <button
          className="secondary"
          onClick={() => void onClean()}
          disabled={!free || busy || state === "cleaning"}
        >
          {state === "cleaning" ? "正在清理…" : free ? `清理 ${formatSize(free)}` : "清理"}
        </button>
        <span className="muted" role="status">
          {busy ? "安装完成后才能清理" : state === "done" ? "清理完成" : ""}
        </span>
      </div>
    </section>
  );
}

/** 手动拖拽安装的用户 PATH 里没有 aidock，在这里补装。 */
function CliPanel() {
  const [status, setStatus] = useState<CliStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const [error, setError] = useState<ErrorInfo | null>(null);

  useEffect(() => {
    getCliStatus().then(setStatus, () => {});
  }, []);

  if (!status?.bundled) return null;

  const onInstall = async () => {
    setBusy(true);
    setError(null);
    try {
      await installCli();
      setStatus({ ...status, installed: true });
      setMessage("装好了，重新打开终端后就能使用 aidock 命令。");
    } catch (e) {
      setError(toError(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="panel">
      <h2>aidock 命令</h2>
      <p className="muted">
        {status.installed
          ? "已安装。客服远程协助时，可能会请你在终端里运行 aidock doctor。"
          : "装好后可以在终端里使用 aidock 命令，方便客服远程协助。"}
      </p>
      {message && <p role="status">{message}</p>}
      {error && <ErrorText error={error} />}
      {!status.installed && (
        <button className="secondary" onClick={() => void onInstall()} disabled={busy}>
          {busy ? "正在安装…" : "安装 aidock 命令"}
        </button>
      )}
    </section>
  );
}
