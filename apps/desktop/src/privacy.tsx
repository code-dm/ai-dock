import { useEffect, useState } from "react";
import { getPrivacy, setStats, toError, type ErrorInfo, type Privacy } from "./api";
import { Dialog, ErrorText } from "./ui";

function StatsDetail() {
  return (
    <>
      <p>
        每次安装、更新或卸载后，上报这几项：哪个工具、做了什么、成功还是失败（以及失败的类别）、Windows
        还是 macOS、AIDock 的版本。
      </p>
      <p className="muted">不包含你的姓名、账号、文件，也不包含能识别这台电脑的编号。上报时也不记录你的 IP 地址。</p>
    </>
  );
}

/** 第一次启动时询问，两个选择都可以正常使用。没有选择之前不会上报。 */
export function StatsPrompt() {
  const [open, setOpen] = useState(false);
  const [error, setError] = useState<ErrorInfo | null>(null);
  useEffect(() => {
    getPrivacy().then(
      (p) => setOpen(p.available && p.stats === null),
      () => {},
    );
  }, []);
  if (!open) return null;

  const choose = (allow: boolean) =>
    setStats(allow).then(
      () => setOpen(false),
      (e) => setError(toError(e)),
    );
  return (
    <Dialog
      title="愿意帮忙改进 AIDock 吗？"
      // 按 Esc 关闭不算选择，下次启动再问
      onClose={() => setOpen(false)}
      actions={
        <>
          <button className="secondary" onClick={() => void choose(false)}>
            不同意
          </button>
          <button className="secondary" onClick={() => void choose(true)}>
            同意
          </button>
        </>
      }
    >
      <p>我们想统计各个工具的安装成功率，好知道哪里需要修。</p>
      <StatsDetail />
      <p className="muted">不同意也能正常使用，以后可以在“设置”里更改。</p>
      {error && <ErrorText error={error} />}
    </Dialog>
  );
}

/** 设置页里的开关。 */
export function PrivacyPanel() {
  const [data, setData] = useState<Privacy | null>(null);
  const [error, setError] = useState<ErrorInfo | null>(null);
  useEffect(() => {
    getPrivacy().then(setData, () => {});
  }, []);
  if (!data) return null;

  if (!data.available) {
    return (
      <section className="panel">
        <h2>隐私</h2>
        <p>AIDock 不收集你的个人信息和使用数据。</p>
      </section>
    );
  }
  const onChange = async (stats: boolean) => {
    setError(null);
    try {
      await setStats(stats);
      setData({ ...data, stats });
    } catch (e) {
      setError(toError(e));
    }
  };
  return (
    <section className="panel">
      <h2>隐私</h2>
      <label className="check">
        <input
          type="checkbox"
          checked={data.stats === true}
          onChange={(e) => void onChange(e.target.checked)}
        />
        上报匿名安装统计
      </label>
      <StatsDetail />
      {error && <ErrorText error={error} />}
    </section>
  );
}
