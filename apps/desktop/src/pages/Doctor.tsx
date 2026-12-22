import { useCallback, useEffect, useState } from "react";
import { diagnose, toError, type Diagnosis, type ErrorInfo } from "../api";
import { copyText, ErrorText, Icon } from "../ui";

const LEVELS = { ok: "正常", info: "说明", warn: "注意", fail: "异常" } as const;

export function DoctorPage() {
  const [data, setData] = useState<Diagnosis | null>(null);
  const [error, setError] = useState<ErrorInfo | null>(null);
  const [copied, setCopied] = useState("");

  const run = useCallback(() => {
    setData(null);
    setError(null);
    setCopied("");
    diagnose().then(setData, (e) => setError(toError(e)));
  }, []);
  useEffect(run, [run]);

  const problems = data?.checks.filter((c) => c.level === "warn" || c.level === "fail").length ?? 0;
  const running = !data && !error;

  return (
    <>
      <header className="page-head">
        <h1>诊断</h1>
        <p className="muted" role="status">
          {running && "正在检查系统、磁盘和网络，大约需要 10 秒…"}
          {data && (problems ? `发现 ${problems} 个需要注意的地方` : "一切正常")}
        </p>
      </header>
      {error && (
        <section className="panel">
          <ErrorText error={error} />
        </section>
      )}
      {running && <div className="bar loop"><i /></div>}
      {data && (
        <ul className="checks">
          {data.checks.map((c, i) => (
            <li key={i} className={c.level}>
              <Icon name={c.level} />
              <div>
                <strong>{c.name}</strong>
                <span className="sr">（{LEVELS[c.level]}）</span>
                <p>{c.detail}</p>
                {c.advice && <p className="advice">{c.advice}</p>}
              </div>
            </li>
          ))}
        </ul>
      )}
      <div className="row start">
        <button className="secondary" onClick={run} disabled={running}>
          重新检查
        </button>
        {data && (
          <button
            className="secondary"
            onClick={() =>
              void copyText(data.report).then((ok) =>
                setCopied(ok ? "已复制，可以发给客服" : "复制失败，请截图发给客服"),
              )
            }
          >
            复制诊断报告
          </button>
        )}
        <span className="muted" role="status">
          {copied}
        </span>
      </div>
    </>
  );
}
