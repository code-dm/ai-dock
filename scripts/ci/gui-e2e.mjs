// CI 用：在 Windows 上操作真正的 AIDock 窗口（通过 WebView2 的调试端口），真实安装 Kimi 再卸载。
// 会改动所在的电脑，只在 CI 的临时机器上运行。用法：node gui-e2e.mjs <AIDock.exe> <截图目录>
import { execFileSync, spawn } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";

if (process.env.CI !== "true") throw new Error("只能在 CI 中运行");
const [exe, out] = process.argv.slice(2);
mkdirSync(out, { recursive: true });
const PORT = 9333;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const pwsh = (...args) => execFileSync("pwsh", ["-NoProfile", ...args], { encoding: "utf8" });

// 打开 WebView2 的调试端口。环境变量和注册表两种方式都是微软文档里的，有的环境只认其中一种
const DEBUG_ARGS = `--remote-debugging-port=${PORT}`;
pwsh(
  "-Command",
  `$k = 'HKCU:\\Software\\Policies\\Microsoft\\Edge\\WebView2\\AdditionalBrowserArguments'
   New-Item -Force $k | Out-Null
   Set-ItemProperty $k -Name 'AIDock.exe' -Value '${DEBUG_ARGS}'`,
);

const app = spawn(exe, [], {
  stdio: "inherit",
  env: {
    ...process.env,
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: DEBUG_ARGS,
  },
});
let exitCode = null;
app.on("exit", (c) => (exitCode = c));

async function until(what, ms, fn) {
  const end = Date.now() + ms;
  let last;
  while (Date.now() < end) {
    try {
      const v = await fn();
      if (v) return v;
    } catch (e) {
      last = e;
    }
    await sleep(200);
  }
  throw new Error(`等待超时：${what}${last ? `（${last.message}）` : ""}`);
}

const target = await until("AIDock 窗口", 60_000, async () => {
  const list = await (await fetch(`http://127.0.0.1:${PORT}/json`)).json();
  return list.find((t) => t.type === "page");
}).catch((e) => {
  // 分清是窗口没出来，还是调试端口没打开
  console.log(`AIDock 退出码：${exitCode}`);
  try {
    console.log(pwsh("-File", "scripts/ci/gui-diagnose.ps1", `${out}/desktop.png`));
  } catch (d) {
    console.log(`收集信息失败：${d.message}`);
  }
  console.log(`::error::界面测试失败：${e.message}`);
  app.kill();
  process.exit(1);
});
const ws = new WebSocket(target.webSocketDebuggerUrl);
await new Promise((ok, bad) => ((ws.onopen = ok), (ws.onerror = bad)));
let seq = 0;
const waiting = new Map();
ws.onmessage = (m) => {
  const r = JSON.parse(m.data);
  waiting.get(r.id)?.(r);
};
const cdp = (method, params = {}) =>
  new Promise((ok, bad) => {
    const id = ++seq;
    waiting.set(id, (r) => (r.error ? bad(new Error(r.error.message)) : ok(r.result)));
    ws.send(JSON.stringify({ id, method, params }));
  });
async function js(expression) {
  const r = await cdp("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? "脚本出错");
  return r.result.value;
}
const text = (sel) => js(`document.querySelector(${JSON.stringify(sel)})?.innerText ?? ""`);
const has = (sel, s, ms = 10_000) =>
  until(`${sel} 出现“${s}”`, ms, async () => (await text(sel)).includes(s));
const click = (scope, label) =>
  until(`按钮“${label}”`, 10_000, () =>
    js(`(() => {
      const b = [...document.querySelectorAll(${JSON.stringify(scope)} + " button")]
        .find((b) => !b.disabled && (b.textContent.trim() === ${JSON.stringify(label)}
          || b.getAttribute("aria-label") === ${JSON.stringify(label)}));
      b?.click();
      return !!b;
    })()`),
  );
async function shot(name) {
  const { data } = await cdp("Page.captureScreenshot");
  writeFileSync(`${out}/${name}.png`, Buffer.from(data, "base64"));
}
const step = (s) => console.log(`[${Math.round(performance.now() / 1000)}s] ${s}`);
const KIMI = "[data-tool=kimi]";
const appCount = () =>
  Number(
    pwsh("-Command", "@(Get-Process | Where-Object { $_.Path -like \"$env:LOCALAPPDATA\\Programs\\*kimi*\" }).Count"),
  );

try {
  await has(KIMI, "安装", 60_000);
  await shot("1-tools");
  step("工具列表已显示");

  await click(KIMI, "安装");
  await until("对话框显示大小", 40_000, async () => /需要下载\s*\d+ MB/.test(await text(".dialog")));
  await shot("2-plan");
  await click(".dialog", "开始安装");
  await until("下载进度", 60_000, async () => /正在下载 [1-9]\d*%/.test(await text(KIMI)));
  await shot("3-download");
  step("正在下载");

  // 下载中关闭窗口：应当先询问，而不是直接退出
  pwsh("-Command", `[void](Get-Process -Id ${app.pid}).CloseMainWindow()`);
  await has(".dialog", "正在安装，确定要退出吗");
  await click(".dialog", "继续安装");
  step("关闭窗口时有确认");

  if ((await text(KIMI)).includes("取消")) {
    await click(KIMI, "取消");
    await until("取消完成", 20_000, async () => !/正在/.test(await text(KIMI)));
    if (/已安装|失败/.test(await text(KIMI))) throw new Error(`取消后状态不对：${await text(KIMI)}`);
    step("已取消下载");
    await click(KIMI, "安装");
    await click(".dialog", "开始安装");
  } else {
    step("下载太快，跳过取消");
  }

  await until("安装完成", 300_000, async () => {
    const t = await text(KIMI);
    if (t.includes("重试")) throw new Error(t);
    return t.includes("安装好了") && /已安装 \d/.test(t);
  });
  await shot("4-installed");
  step("安装完成");

  await click(KIMI, "打开");
  await until("Kimi 启动", 40_000, () => appCount() > 0);
  step("Kimi 已打开");

  // 应用运行时卸载：提示先退出，退出后点“重试”能成功
  const uninstall = async () => {
    await click(KIMI, "Kimi的更多操作");
    await click(KIMI, "卸载");
    await click(".dialog", "卸载");
  };
  await uninstall();
  await has(KIMI, "正在运行", 60_000);
  await shot("5-running");
  pwsh("-File", "scripts/ci/stop-apps.ps1");
  await click(KIMI, "重试");
  await has(KIMI, "已卸载", 180_000);
  step("运行时卸载有提示，退出后卸载成功");

  await click(".side", "诊断");
  await until("诊断完成", 60_000, async () => (await text("main")).includes("复制诊断报告"));
  await shot("6-doctor");
  const report = await text(".checks");
  console.log(report);
  if (report.includes("（异常）")) throw new Error("诊断结果有异常项");

  await click(".side", "设置");
  await until("占用统计", 60_000, async () => /下载缓存\s*[\d.]+ MB/.test(await text("main")));
  await shot("7-settings");
  step("全部通过");
} catch (e) {
  await shot("失败时").catch(() => {});
  console.log(await text("main").catch(() => ""));
  console.log(`::error::界面测试失败：${e.message.replaceAll("\n", " ")}（AIDock 退出码 ${exitCode}）`);
  process.exitCode = 1;
} finally {
  ws.close();
  app.kill();
}
