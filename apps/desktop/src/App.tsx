import { useEffect, useState } from "react";
import { getEnvironment, type EnvironmentInfo } from "./api";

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

      <p className="hint">工具列表与一键安装将在后续版本提供。</p>
    </main>
  );
}
