// 模拟后端：`pnpm dev` 后直接用浏览器打开即可看界面，也用于前端测试。
import { mockIPC } from "@tauri-apps/api/mocks";
import type { Channel } from "@tauri-apps/api/core";
import type { Check, Contact, EngineEvent, ErrorInfo, Privacy, Tool, UpdateInfo } from "./api";

const MB = 1024 * 1024;

const tool = (t: Partial<Tool> & Pick<Tool, "id" | "name" | "category" | "description">): Tool => ({
  homepage: "https://example.com",
  notes: null,
  command: null,
  status: { state: "not-installed" },
  managed: false,
  featured: false,
  ...t,
});

const OVERSEAS = "需当地网络与服务可用";

export const TOOLS: Tool[] = [
  tool({ id: "chatgpt", name: "ChatGPT", category: "chat", notes: OVERSEAS, description: "OpenAI 推出的 AI 助手，可以聊天、写作、分析文件" }),
  tool({ id: "claude-code", name: "Claude Code", category: "coding", notes: OVERSEAS, command: "claude", description: "Anthropic 推出的命令行编程助手，在终端里帮你写代码" }),
  tool({ id: "codex", name: "Codex CLI", category: "coding", notes: OVERSEAS, command: "codex", description: "OpenAI 推出的命令行编程助手" }),
  tool({ id: "doubao", name: "豆包", category: "chat", description: "字节跳动推出的 AI 助手，可以聊天、写作、翻译、总结网页" }),
  tool({ id: "kimi", name: "Kimi", category: "chat", managed: true, status: { state: "installed", version: "3.2.35" }, description: "月之暗面推出的 AI 助手，擅长阅读长文档、搜索和写作" }),
  tool({ id: "trae-cn", name: "TRAE CN", category: "coding", status: { state: "installed", version: "3.4.42" }, description: "字节跳动推出的 AI 编程工具（国内版），用对话就能写代码、做应用" }),
  tool({ id: "workbuddy", name: "WorkBuddy", category: "office", description: "腾讯推出的办公智能体，能处理文档、表格和日常办公任务" }),
];

const CHECKS: Check[] = [
  { name: "系统", level: "ok", detail: "Windows 10.0.26100，x64", advice: null, fix: null },
  { name: "磁盘空间", level: "warn", detail: "剩余 3.2 GB", advice: "清理一些不用的文件再安装，较大的应用需要 3 GB 左右", fix: null },
  { name: "国内镜像", level: "ok", detail: "可以连接", advice: null, fix: null },
  { name: "官方下载服务器", level: "warn", detail: "ChatGPT 连接不上（persistent.oaistatic.com）", advice: "这些工具暂时不能安装，其他工具不受影响。请稍后重试，或换一个网络", fix: null },
  { name: "Node.js", level: "info", detail: "未安装，需要时会自动安装", advice: null, fix: null },
  { name: "安装记录", level: "ok", detail: "通过 AIDock 安装了 1 个工具", advice: null, fix: null },
  { name: "应用安装服务", level: "warn", detail: "AppXSvc 被禁用", advice: "ChatGPT 可能装不上。通常是系统优化软件关掉的，可以一键恢复", fix: "appx-services" },
];

export interface Mock {
  calls: string[];
  /** 下一次安装会返回的错误 */
  failWith: ErrorInfo | null;
  planError: ErrorInfo | null;
  freeSpace: number;
  /** 正在运行的工具，退出后才能卸载 */
  running: Set<string>;
  /** 请它退出时不肯退出的工具 */
  stubborn: Set<string>;
  contact: Contact | null;
  privacy: Privacy;
  update: UpdateInfo | null;
}

const QR =
  "data:image/svg+xml," +
  encodeURIComponent(
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><rect width="8" height="8" fill="#fff"/><path d="M1 1h2v2H1zM5 1h2v2H5zM1 5h2v2H1zM4 4h1v1H4zM6 6h1v1H6z"/></svg>',
  );
const CONTACT: Contact = {
  support: { wechat: "example-wechat", wechat_qr_url: QR, hours: "工作日 9:00-18:00", wecom_url: "https://example.com" },
  groups: [
    { name: "AIDock 交流一群", number: "10000", qr: { kind: "group", image_url: QR, expires_at: Date.now() / 1000 + 86400 } },
    { name: "AIDock 交流二群" },
  ],
};

/** `tick` 是每一步的间隔；测试里设得很小。 */
export function setup(tick = 120): Mock {
  const tools = structuredClone(TOOLS);
  const mock: Mock = {
    calls: [],
    failWith: null,
    planError: null,
    freeSpace: 86_000 * MB,
    running: new Set(),
    stubborn: new Set(),
    contact: CONTACT,
    privacy: { available: true, stats: false },
    update: null,
  };
  let cancelled = false;
  let storage = { cache: 312 * MB, runtime: 118 * MB, runtime_in_use: false };
  const wait = (ms = tick) => new Promise((r) => setTimeout(r, ms));
  const find = (id: string) => tools.find((t) => t.id === id)!;

  async function install(id: string, on: (e: EngineEvent) => void) {
    const t = find(id);
    cancelled = false;
    on({ kind: "step", step: "check-dependencies" });
    await wait();
    if (mock.failWith) {
      const e = mock.failWith;
      mock.failWith = null;
      throw e;
    }
    if (t.status.state !== "installed") {
      if (t.command) {
        on({ kind: "step", step: "prepare-node" });
        await wait();
        on({ kind: "step", step: "install-package" });
        await wait(tick * 5);
      } else {
        on({ kind: "step", step: "download" });
        const total = 918 * MB;
        for (let i = 0; i <= 100; i++) {
          if (cancelled) throw { kind: "cancelled", message: "已取消", detail: null };
          on({ kind: "download", what: t.name, downloaded: (total * i) / 100, total });
          await wait();
        }
        on({ kind: "step", step: "verify" });
        await wait(tick * 5);
        on({ kind: "step", step: "install-app" });
        await wait(tick * 5);
      }
      t.status = { state: "installed", version: "2.41.16" };
      t.managed = true;
    }
    on({ kind: "step", step: "configure" });
    return { version: "2.41.16", commands: t.command ? [t.command] : [], path_changed: false };
  }

  mockIPC(
    async (cmd, payload) => {
      mock.calls.push(cmd);
      const args = (payload ?? {}) as { id: string; allow: boolean; force: boolean; onEvent: Channel<EngineEvent> };
      switch (cmd) {
        case "environment":
          return { appVersion: "0.1.0", osName: "Windows", osVersion: "10.0.26100", platform: "windows", arch: "x64" };
        case "cli_status":
          return { installed: false, bundled: true };
        case "install_cli":
          return "aidock";
        case "check_update":
          return mock.update;
        case "install_update":
          return new Promise(() => {}); // 真实应用会重启，不会返回
        case "contact":
          return mock.contact;
        case "privacy":
          return { ...mock.privacy };
        case "set_stats":
          mock.privacy.stats = args.allow;
          return null;
        case "list_tools":
          return structuredClone(tools);
        case "plan":
          await wait();
          if (mock.planError) throw mock.planError;
          return { version: "2.41.16", size: 918 * MB, need: 3213 * MB, free: mock.freeSpace };
        case "install":
          return install(args.id, (e) => args.onEvent.onmessage(e));
        case "quit_tool":
          await wait();
          if (mock.stubborn.has(args.id) && !args.force)
            throw { kind: "wont-quit", message: `${find(args.id).name} 没有退出，可能正在等你确认`, detail: null };
          mock.running.delete(args.id);
          return null;
        case "open_tool":
          mock.running.add(args.id);
          return null;
        case "uninstall": {
          if (mock.running.has(args.id))
            throw { kind: "running", message: `${find(args.id).name} 正在运行，请先退出它再重试`, detail: null };
          args.onEvent.onmessage({ kind: "step", step: "remove-package" });
          await wait(tick * 5);
          const t = find(args.id);
          t.status = { state: "not-installed" };
          t.managed = false;
          return null;
        }
        case "cancel":
          return (cancelled = true);
        case "diagnose":
          await wait(tick * 5);
          return { checks: CHECKS, report: "诊断报告" };
        case "fix":
          await wait();
          return "已恢复。请重启电脑，然后再安装 ChatGPT";
        case "storage":
          return storage;
        case "cleanup":
          return (storage = { cache: 0, runtime: 0, runtime_in_use: false });
        default:
          return null;
      }
    },
    { shouldMockEvents: true },
  );
  return mock;
}
