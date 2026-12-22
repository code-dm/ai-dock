import support from "../support.json";

/** 内置的客服信息；后台上线后由远程配置覆盖。留空的项不显示。 */
const CONTACT: [string, string][] = [
  ["客服微信", support.wechat],
  ["客服电话", support.phone],
  ["服务时间", support.hours],
  ...(support.groups as { name: string; number: string }[]).map(
    (g): [string, string] => [g.name, g.number],
  ),
];

const FAQ = [
  {
    q: "下载很慢，或者一直失败怎么办？",
    a: "已经下载的部分会保留，点“重试”会接着下载。如果一直失败，请到“诊断”页看看是哪个服务器连不上，或者换一个网络（比如手机热点）再试。",
  },
  {
    q: "提示“正在运行，请先退出它”？",
    a: "更新或卸载前需要先退出这个应用。Windows 上关闭窗口后，它可能还在任务栏右下角，请右键图标选择“退出”；macOS 上请右键程序坞里的图标选择“退出”。",
  },
  {
    q: "装好以后打不开或登录不了？",
    a: "标有“需当地网络与服务可用”的工具由境外公司提供，是否能用取决于它的服务范围和你的网络。AIDock 只协助安装，不提供账号，也不提供网络代理。",
  },
  {
    q: "“命令行工具”怎么用？",
    a: "安装好后点“打开”，会弹出一个终端窗口并启动它，按提示登录即可。以后也可以自己打开终端，输入命令名来启动。",
  },
  {
    q: "安装包安全吗？",
    a: "安装包都从官方渠道下载，安装前会检查开发公司的数字签名。签名对不上的文件会被删除，不会安装。",
  },
  {
    q: "为什么有的工具不能在这里卸载？",
    a: "AIDock 只卸载由它安装的工具。你自己装的应用，请在系统设置里卸载。",
  },
];

export function HelpPage() {
  const contact = CONTACT.filter(([, v]) => v);
  return (
    <>
      <header className="page-head">
        <h1>帮助</h1>
        <p className="muted">常见问题的解决办法。</p>
      </header>
      {contact.length > 0 && (
        <section className="panel">
          <h2>联系客服</h2>
          <dl>
            {contact.map(([k, v]) => (
              <div key={k} className="contents">
                <dt>{k}</dt>
                <dd className="selectable">{v}</dd>
              </div>
            ))}
          </dl>
        </section>
      )}
      <div className="faq">
        {FAQ.map(({ q, a }) => (
          <details key={q}>
            <summary>{q}</summary>
            <p>{a}</p>
          </details>
        ))}
      </div>
    </>
  );
}
