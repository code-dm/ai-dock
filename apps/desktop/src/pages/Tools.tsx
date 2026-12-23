import { useEffect, useState } from "react";
import {
  getPlan,
  openHomepage,
  openTool,
  toError,
  type Category,
  type ErrorInfo,
  type Plan,
  type Tool,
} from "../api";
import { formatEta, formatSize } from "../format";
import { useTasks, type Action, type Progress, type Quit, type TaskQueue, type TaskState } from "../tasks";
import { ContactCodes } from "./Contact";
import { Dialog, ErrorText, Icon, Logo, Menu, type MenuItem } from "../ui";

const GROUPS: { category: Category; title: string }[] = [
  { category: "chat", title: "聊天助手" },
  { category: "office", title: "办公助手" },
  { category: "coding", title: "编程工具" },
];

const STEPS: Record<Progress["step"], string> = {
  quit: "正在退出应用…",
  "check-dependencies": "正在准备…",
  "prepare-git": "正在准备 Git",
  "prepare-node": "正在准备运行环境",
  download: "正在下载",
  verify: "正在检查官方签名…",
  "install-app": "正在安装…",
  "install-package": "正在下载并安装…",
  configure: "正在完成设置…",
  "remove-package": "正在卸载…",
};

/** 推荐的工具单独放在最前面，不在分类里重复出现。 */
const SECTIONS: { title: string; has: (t: Tool) => boolean }[] = [
  { title: "推荐", has: (t) => t.featured },
  ...GROUPS.map(({ category, title }) => ({
    title,
    has: (t: Tool) => !t.featured && t.category === category,
  })),
];

type Pending = { tool: Tool; action: "install" | "uninstall" };

export function ToolsPage(props: {
  tools: Tool[] | null;
  error: ErrorInfo | null;
  queue: TaskQueue;
  isMac: boolean;
  onReload: () => void;
}) {
  const { tools, error, queue, isMac } = props;
  const tasks = useTasks(queue);
  const [pending, setPending] = useState<Pending | null>(null);

  if (error) {
    return (
      <section className="panel">
        <ErrorText error={error} />
        <button onClick={props.onReload}>重试</button>
      </section>
    );
  }

  return (
    <>
      <header className="page-head hero">
        <div className="hero-text">
          <h1>AI 工具</h1>
          <p className="muted">选一个点“安装”，剩下的交给 AIDock。安装包都来自官方，并且会检查签名。</p>
        </div>
        <ContactCodes />
      </header>
      {!tools && <p className="muted">正在检查已安装的工具…</p>}
      {SECTIONS.map(({ title, has }) => {
        const list = tools?.filter(has) ?? [];
        if (!list.length) return null;
        return (
          <section key={title} aria-label={title}>
            <h2 className="group">{title}</h2>
            <div className="grid">
              {list.map((tool) => (
                <ToolCard
                  key={tool.id}
                  tool={tool}
                  task={tasks[tool.id]}
                  isMac={isMac}
                  onAsk={(action) => setPending({ tool, action })}
                  onRun={(action, quit) => queue.add(tool.id, action, quit)}
                  onCancel={() => void queue.cancel(tool.id)}
                  onDismiss={() => queue.dismiss(tool.id)}
                />
              ))}
            </div>
          </section>
        );
      })}
      {pending?.action === "install" && (
        <InstallDialog
          tool={pending.tool}
          onClose={() => setPending(null)}
          onConfirm={() => {
            queue.add(pending.tool.id, "install");
            setPending(null);
          }}
        />
      )}
      {pending?.action === "uninstall" && (
        <UninstallDialog
          tool={pending.tool}
          onClose={() => setPending(null)}
          onConfirm={() => {
            queue.add(pending.tool.id, "uninstall");
            setPending(null);
          }}
        />
      )}
    </>
  );
}

function statusText(tool: Tool): string {
  switch (tool.status.state) {
    case "installed":
      return ["已安装", tool.status.version].filter(Boolean).join(" ");
    case "unsupported":
      return "不支持这台电脑";
    case "unknown":
      return "没能检测到是否已安装";
    case "not-installed":
      return tool.command ? "命令行工具" : "";
  }
}

function ToolCard(props: {
  tool: Tool;
  task: TaskState | undefined;
  isMac: boolean;
  onAsk: (a: "install" | "uninstall") => void;
  onRun: (a: Action, quit?: Quit) => void;
  onCancel: () => void;
  onDismiss: () => void;
}) {
  const { tool, task } = props;
  const [error, setError] = useState<ErrorInfo | null>(null);
  const [opening, setOpening] = useState(false);
  const installed = tool.status.state === "installed";
  const active = task?.phase === "queued" || task?.phase === "running";

  const attempt = async (fn: () => Promise<void>) => {
    setError(null);
    try {
      await fn();
    } catch (e) {
      setError(toError(e));
    }
  };
  const onOpen = async () => {
    setOpening(true);
    props.onDismiss();
    await attempt(() => openTool(tool.id));
    setOpening(false);
  };

  const menu: MenuItem[] = [];
  if (installed && tool.managed)
    menu.push({ label: "检查更新", onSelect: () => props.onRun("update") });
  menu.push({ label: "打开官网", onSelect: () => void attempt(() => openHomepage(tool.id)) });
  if (installed && tool.managed)
    menu.push({ label: "卸载", danger: true, onSelect: () => props.onAsk("uninstall") });

  return (
    <article className="card" aria-label={tool.name} data-tool={tool.id}>
      <div className="card-top">
        <Logo tool={tool} />
        <div className="card-title">
          <h3>{tool.name}</h3>
          <p className={installed ? "status on" : "status"}>{statusText(tool)}</p>
        </div>
        {!active && (
          <div className="card-actions">
            {installed ? (
              <button className="secondary" onClick={() => void onOpen()} disabled={opening}>
                {opening ? "正在打开…" : "打开"}
              </button>
            ) : (
              tool.status.state !== "unsupported" && (
                <button onClick={() => props.onAsk("install")}>安装</button>
              )
            )}
            <Menu label={`${tool.name}的更多操作`} items={menu} />
          </div>
        )}
      </div>
      <p className="desc">{tool.description}</p>
      {tool.notes && !active && <p className="note">{tool.notes}</p>}
      {installed && !tool.managed && !active && (
        <p className="note">不是通过 AIDock 安装的，更新和卸载请用原来的方式</p>
      )}
      {error && <ErrorText error={error} />}
      {task && <TaskView {...props} task={task} />}
    </article>
  );
}

function TaskView(props: {
  tool: Tool;
  task: TaskState;
  isMac: boolean;
  onRun: (a: Action, quit?: Quit) => void;
  onCancel: () => void;
  onDismiss: () => void;
}) {
  const { task, tool } = props;
  const next = task.action === "uninstall" ? "卸载" : "继续";
  switch (task.phase) {
    case "queued":
      return (
        <div className="task row">
          <span>排队中，前面的完成后自动开始</span>
          <button className="ghost" onClick={props.onCancel}>
            取消
          </button>
        </div>
      );
    case "running":
      return <ProgressView {...task} onCancel={props.onCancel} />;
    case "failed":
      return (
        <div className="task">
          <ErrorText error={task.error} />
          <div className="row end">
            <button className="ghost" onClick={props.onDismiss}>
              知道了
            </button>
            {task.error.kind === "running" ? (
              <button onClick={() => props.onRun(task.action, "ask")}>退出并{next}</button>
            ) : task.error.kind === "wont-quit" ? (
              <button className="danger" onClick={() => props.onRun(task.action, "force")}>
                强制退出并{next}
              </button>
            ) : (
              <button className="secondary" onClick={() => props.onRun(task.action)}>
                重试
              </button>
            )}
          </div>
        </div>
      );
    case "done":
      return (
        <div className="task done" role="status">
          <div className="row">
            <span>
              <Icon name="ok" /> {doneText(tool, task, props.isMac)}
            </span>
            <button className="ghost" onClick={props.onDismiss}>
              知道了
            </button>
          </div>
          {task.warnings.map((w) => (
            <p className="note" key={w}>
              {w}
            </p>
          ))}
        </div>
      );
  }
}

function doneText(
  tool: Tool,
  task: Extract<TaskState, { phase: "done" }>,
  isMac: boolean,
): string {
  if (task.action === "uninstall") return "已卸载";
  if (task.action === "update") return "已经是最新版本";
  const cmd = task.result?.commands[0];
  if (cmd) return `安装好了。点“打开”，或在新的终端窗口里输入 ${cmd}`;
  return `安装好了。以后可以在${isMac ? "“应用程序”" : "开始菜单"}里找到 ${tool.name}`;
}

function ProgressView(props: {
  progress: Progress;
  cancelling: boolean;
  onCancel: () => void;
}) {
  const { progress, cancelling, onCancel } = props;
  const d = progress.download;
  const total = d?.total ?? 0;
  const percent = d && total > 0 ? Math.min(100, (d.downloaded / total) * 100) : null;
  // 下完之后还要解压，此时进度条改为滚动状态
  const downloading = percent !== null && percent < 100;
  const left =
    downloading && d && progress.speed ? formatEta((total - d.downloaded) / progress.speed) : null;

  return (
    <div className="task">
      <div className="row">
        <span>
          {cancelling ? "正在取消…" : STEPS[progress.step]}
          {downloading && !cancelling && <b className="num"> {Math.floor(percent)}%</b>}
        </span>
        {progress.cancellable && !cancelling && (
          <button className="ghost" onClick={onCancel}>
            取消
          </button>
        )}
      </div>
      <div
        className={downloading ? "bar" : "bar loop"}
        role="progressbar"
        aria-label="安装进度"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={downloading ? Math.floor(percent) : undefined}
      >
        <i style={downloading ? { width: `${percent}%` } : undefined} />
      </div>
      <p className="muted num small">
        {downloading && d
          ? [
              `${formatSize(d.downloaded)} / ${formatSize(total)}`,
              progress.speed ? `${formatSize(progress.speed)}/秒` : null,
              left,
            ]
              .filter(Boolean)
              .join("，")
          : "请不要关闭 AIDock"}
      </p>
    </div>
  );
}

function InstallDialog(props: { tool: Tool; onClose: () => void; onConfirm: () => void }) {
  const { tool } = props;
  const [plan, setPlan] = useState<Plan | null>(null);
  const [error, setError] = useState<ErrorInfo | null>(null);
  const [round, setRound] = useState(0);

  useEffect(() => {
    let stale = false;
    setPlan(null);
    setError(null);
    getPlan(tool.id).then(
      (p) => !stale && setPlan(p),
      (e) => !stale && setError(toError(e)),
    );
    return () => {
      stale = true;
    };
  }, [tool.id, round]);

  const short = plan?.need != null && plan.free != null && plan.free < plan.need;
  const value = (v: number | string | null | undefined, unknown = "未知") =>
    plan ? (typeof v === "number" ? formatSize(v) : (v ?? unknown)) : "正在查询…";

  return (
    <Dialog
      title={`安装 ${tool.name}`}
      icon={<Logo tool={tool} />}
      onClose={props.onClose}
      actions={
        <>
          <button className="secondary" onClick={props.onClose}>
            取消
          </button>
          {error?.kind === "network" ? (
            <button onClick={() => setRound(round + 1)}>重试</button>
          ) : (
            <button onClick={props.onConfirm} disabled={!!error || short}>
              开始安装
            </button>
          )}
        </>
      }
    >
      {error ? (
        <ErrorText error={error} />
      ) : tool.command ? (
        <p>
          这是一个在终端里使用的工具。AIDock 会从国内镜像下载，并自动准备好它需要的运行环境，
          不会改动你电脑上已有的软件。
        </p>
      ) : (
        <dl>
          <dt>版本</dt>
          <dd>{value(plan?.version, "官方最新版")}</dd>
          <dt>需要下载</dt>
          <dd className="num">{value(plan?.size)}</dd>
          <dt>磁盘空间</dt>
          <dd className="num">
            {plan?.need != null && plan.free != null
              ? `大约需要 ${formatSize(plan.need)}，剩余 ${formatSize(plan.free)}`
              : value(plan?.free)}
          </dd>
        </dl>
      )}
      {short && <p className="error-text">磁盘空间不够，请先清理一些文件。</p>}
      {tool.notes && !error && <p className="note">{tool.notes}</p>}
    </Dialog>
  );
}

function UninstallDialog(props: { tool: Tool; onClose: () => void; onConfirm: () => void }) {
  const { tool } = props;
  return (
    <Dialog
      title={`卸载 ${tool.name}？`}
      icon={<Logo tool={tool} />}
      onClose={props.onClose}
      actions={
        <>
          <button className="secondary" onClick={props.onClose}>
            取消
          </button>
          <button className="danger" onClick={props.onConfirm}>
            卸载
          </button>
        </>
      }
    >
      <p>
        {tool.command
          ? "只会删除这个工具，它的设置和登录信息会保留。"
          : "聊天记录等数据由应用自己管理，AIDock 不会额外删除。如果它正在运行，会先问你要不要退出。"}
      </p>
    </Dialog>
  );
}
