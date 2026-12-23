import { useCallback, useEffect, useRef, useState } from "react";
import { checkUpdate, installUpdate, toError, type ErrorInfo, type UpdateInfo } from "./api";
import { ErrorText } from "./ui";

/** 一直开着不关时，隔多久再检查一次 */
const EVERY = 6 * 3600 * 1000;

export interface Updater {
  update: UpdateInfo | null;
  /** latest：用户手动检查过，没有新版本 */
  state: "idle" | "checking" | "latest" | "installing";
  error: ErrorInfo | null;
  /** 用户点“检查更新” */
  check: () => void;
  install: () => void;
}

/** 检查和安装 AIDock 自己的更新。放在最外层：切换页面不会重复检查，也不会丢掉“正在更新”的状态。 */
export function useUpdater(): Updater {
  const [update, setUpdate] = useState<UpdateInfo | null>(null);
  const [state, setState] = useState<Updater["state"]>("idle");
  const [error, setError] = useState<ErrorInfo | null>(null);
  const last = useRef(0);
  const installing = useRef(false);

  const auto = useCallback(() => {
    if (installing.current || Date.now() - last.current < EVERY) return;
    last.current = Date.now();
    // 检查失败不打扰用户（比如离线），下次再查
    checkUpdate().then(setUpdate, () => {});
  }, []);

  useEffect(() => {
    auto();
    // 电脑睡眠时定时器会停，所以定得短一些，并且回到窗口时也看一下，到时间了才真的检查
    const timer = setInterval(auto, 10 * 60 * 1000);
    window.addEventListener("focus", auto);
    return () => {
      clearInterval(timer);
      window.removeEventListener("focus", auto);
    };
  }, [auto]);

  const check = () => {
    last.current = Date.now();
    setState("checking");
    setError(null);
    checkUpdate().then(
      (u) => {
        setUpdate(u);
        setState(u ? "idle" : "latest");
      },
      (e) => {
        setError(toError(e));
        setState("idle");
      },
    );
  };

  const install = () => {
    installing.current = true;
    setState("installing");
    setError(null);
    // 成功后应用会重启，不会回到这里
    installUpdate().catch((e) => {
      installing.current = false;
      setError(toError(e));
      setState("idle");
    });
  };

  return { update, state, error, check, install };
}

function InstallButton({ updater, busy }: { updater: Updater; busy: boolean }) {
  return (
    <button onClick={updater.install} disabled={busy || updater.state !== "idle"}>
      {updater.state === "installing" ? "正在更新…" : "更新并重启"}
    </button>
  );
}

/** 有新版本时显示在每一页的顶部。 */
export function UpdateBanner({ updater, busy }: { updater: Updater; busy: boolean }) {
  const { update, error } = updater;
  if (!update) return null;
  return (
    <section className={update.mandatory ? "panel banner urgent" : "panel banner"} aria-label="有新版本">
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
      <InstallButton updater={updater} busy={busy} />
    </section>
  );
}

/** 设置页里的“检查更新”。有新版本时，顶部的提示同时出现。 */
export function UpdateCheck({ updater, busy }: { updater: Updater; busy: boolean }) {
  const { update, state, error, check } = updater;
  if (update) {
    return (
      <div className="row start">
        <InstallButton updater={updater} busy={busy} />
        <span className="muted" role="status">
          {busy ? "安装完成后才能更新" : `有新版本 ${update.version}`}
        </span>
      </div>
    );
  }
  return (
    <>
      <div className="row start">
        <button className="secondary" onClick={check} disabled={state === "checking"}>
          {state === "checking" ? "正在检查…" : "检查更新"}
        </button>
        <span className="muted" role="status">
          {state === "latest" ? "已经是最新版本" : ""}
        </span>
      </div>
      {error && <ErrorText error={error} />}
    </>
  );
}
