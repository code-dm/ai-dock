import { clearMocks } from "@tauri-apps/api/mocks";
import { emit } from "@tauri-apps/api/event";
import { cleanup, configure, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import App from "./App";
import { formatEta, formatSize } from "./format";
import { setup, TOOLS, type Mock } from "./mock";

// Windows 的定时器最短约 16 毫秒，模拟下载要一两秒，默认的 1 秒等待不够
configure({ asyncUtilTimeout: 8000 });

let mock: Mock;
beforeEach(() => {
  mock = setup(2);
  render(<App />);
});
afterEach(async () => {
  cleanup();
  // 事件监听是异步注销的，等它完成再清除模拟后端
  await new Promise((r) => setTimeout(r));
  clearMocks();
});

const card = (name: string) => screen.findByRole("article", { name });
const click = (el: HTMLElement, name: string | RegExp) =>
  fireEvent.click(within(el).getByRole("button", { name }));
async function confirmInstall(name: string) {
  click(await card(name), "安装");
  click(await screen.findByRole("dialog", { name: `安装 ${name}` }), "开始安装");
}
const count = (cmd: string) => mock.calls.filter((c) => c === cmd).length;

test("安装：确认大小后开始，完成后变为可打开", async () => {
  const doubao = await card("豆包");
  click(doubao, "安装");
  const dialog = screen.getByRole("dialog", { name: "安装 豆包" });
  await within(dialog).findByText("918 MB");
  expect(count("install")).toBe(0);
  click(dialog, "开始安装");
  await within(doubao).findByText(/正在下载/);
  await within(doubao).findByText(/安装好了/);
  within(doubao).getByText("已安装 2.41.16");
  click(doubao, "打开");
  await waitFor(() => expect(count("open_tool")).toBe(1));
});

test("同时点两个会排队，排队的可以取消", async () => {
  await confirmInstall("豆包");
  await confirmInstall("WorkBuddy");
  const wb = await card("WorkBuddy");
  within(wb).getByText(/排队中/);
  click(wb, "取消");
  expect(within(wb).queryByText(/排队中/)).toBeNull();
  await within(await card("豆包")).findByText(/安装好了/);
  expect(count("install")).toBe(1);
});

test("下载中可以取消，取消后不显示错误", async () => {
  await confirmInstall("豆包");
  const doubao = await card("豆包");
  fireEvent.click(await within(doubao).findByRole("button", { name: "取消" }));
  await within(doubao).findByRole("button", { name: "安装" });
  expect(count("cancel")).toBe(1);
  expect(within(doubao).queryByRole("alert")).toBeNull();
});

test("应用不肯退出时，用户再点一次才强制退出", async () => {
  mock.running.add("kimi");
  mock.stubborn.add("kimi");
  const kimi = await card("Kimi");
  click(kimi, "Kimi的更多操作");
  fireEvent.click(within(kimi).getByRole("menuitem", { name: "卸载" }));
  click(screen.getByRole("dialog", { name: "卸载 Kimi？" }), "卸载");
  fireEvent.click(await within(kimi).findByRole("button", { name: "退出并卸载" }));
  fireEvent.click(await within(kimi).findByRole("button", { name: "强制退出并卸载" }));
  await within(kimi).findByText("已卸载");
  expect(count("quit_tool")).toBe(2);
});

test("用户自己安装的工具可以打开，但不提供更新和卸载", async () => {
  const trae = await card("TRAE CN");
  within(trae).getByText(/不是通过 AIDock 安装的/);
  within(trae).getByRole("button", { name: "打开" });
  click(trae, "TRAE CN的更多操作");
  expect(within(trae).queryByRole("menuitem", { name: "卸载" })).toBeNull();
  expect(within(await card("Kimi")).queryByText(/不是通过 AIDock 安装的/)).toBeNull();
});

test("应用在后台运行时卸载：说明原因，点一下就退出并卸载", async () => {
  mock.running.add("kimi");
  const kimi = await card("Kimi");
  click(kimi, "Kimi的更多操作");
  fireEvent.click(within(kimi).getByRole("menuitem", { name: "卸载" }));
  click(screen.getByRole("dialog", { name: "卸载 Kimi？" }), "卸载");
  await within(kimi).findByText(/只关闭窗口，它可能还在后台运行/);
  expect(count("quit_tool")).toBe(0);
  click(kimi, "退出并卸载");
  await within(kimi).findByText("已卸载");
  expect(count("quit_tool")).toBe(1);
  expect(count("uninstall")).toBe(2);
});

test("安装失败时显示原因和细节，可以重试", async () => {
  mock.failWith = { kind: "network", message: "下载失败，已尝试所有地址", detail: "连接超时" };
  await confirmInstall("豆包");
  const doubao = await card("豆包");
  await within(doubao).findByText("下载失败，已尝试所有地址");
  within(doubao).getByText("连接超时");
  within(doubao).getByText(/请检查网络/);
  click(doubao, "重试");
  await within(doubao).findByText(/安装好了/);
});

test("空间不够或系统太旧时不能开始安装", async () => {
  mock.freeSpace = 1024 * 1024 * 1024;
  click(await card("豆包"), "安装");
  let dialog = screen.getByRole("dialog");
  await within(dialog).findByText(/磁盘空间不够/);
  expect(within(dialog).getByRole<HTMLButtonElement>("button", { name: "开始安装" }).disabled).toBe(true);
  fireEvent.keyDown(document, { key: "Escape" });
  expect(screen.queryByRole("dialog")).toBeNull();

  mock.planError = { kind: "other", message: "需要系统版本 14.0 或更高", detail: null };
  click(await card("ChatGPT"), "安装");
  dialog = screen.getByRole("dialog");
  await within(dialog).findByText(/需要系统版本/);
  expect(within(dialog).getByRole<HTMLButtonElement>("button", { name: "开始安装" }).disabled).toBe(true);
});

test("只有 AIDock 装的工具可以卸载，卸载前要确认", async () => {
  const trae = await card("TRAE CN");
  click(trae, "TRAE CN的更多操作");
  expect(within(trae).queryByRole("menuitem", { name: "卸载" })).toBeNull();

  const kimi = await card("Kimi");
  click(kimi, "Kimi的更多操作");
  fireEvent.click(within(kimi).getByRole("menuitem", { name: "卸载" }));
  expect(count("uninstall")).toBe(0);
  click(screen.getByRole("dialog", { name: "卸载 Kimi？" }), "卸载");
  await within(kimi).findByText("已卸载");
  within(kimi).getByRole("button", { name: "安装" });
});

test("切换页面不影响正在进行的安装，安装中不能清理", async () => {
  await confirmInstall("豆包");
  fireEvent.click(screen.getByRole("button", { name: "设置" }));
  const clean = await screen.findByRole<HTMLButtonElement>("button", { name: /清理/ });
  expect(clean.disabled).toBe(true);
  await waitFor(() => expect(clean.disabled).toBe(false));
  fireEvent.click(clean);
  await screen.findByText("清理完成");
  fireEvent.click(screen.getByRole("button", { name: "工具" }));
  await within(await card("豆包")).findByText(/安装好了/);
});

test("诊断页列出问题和建议", async () => {
  fireEvent.click(await screen.findByRole("button", { name: "诊断" }));
  await screen.findByText("发现 3 个需要注意的地方");
  screen.getByText(/ChatGPT 连接不上/);
  fireEvent.click(screen.getByRole("button", { name: "修复" }));
  expect(count("fix")).toBe(0);
  click(screen.getByRole("dialog"), "继续");
  await screen.findByText(/请重启电脑/);
});

test("安装过程中关闭窗口会先确认", async () => {
  await card("豆包");
  await emit("close-requested");
  const dialog = await screen.findByRole("dialog", { name: /确定要退出吗/ });
  click(dialog, "仍然退出");
  await waitFor(() => expect(count("quit")).toBe(1));
});

/** 换一种后台状态后重新打开应用 */
function reopen(change: (m: Mock) => void) {
  cleanup();
  change(mock);
  render(<App />);
}

test("第一次启动时询问是否同意统计，选过之后不再问", async () => {
  await card("豆包");
  expect(screen.queryByRole("dialog")).toBeNull();

  reopen((m) => (m.privacy = { available: true, stats: null }));
  const dialog = await screen.findByRole("dialog", { name: /改进 AIDock/ });
  expect(count("set_stats")).toBe(0);
  click(dialog, "不同意");
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(mock.privacy.stats).toBe(false);

  fireEvent.click(screen.getByRole("button", { name: "设置" }));
  const box = await screen.findByRole<HTMLInputElement>("checkbox", { name: /匿名安装统计/ });
  expect(box.checked).toBe(false);
  fireEvent.click(box);
  await waitFor(() => expect(box.checked).toBe(true));
  expect(mock.privacy.stats).toBe(true);

  // 没有统计功能的版本：不询问
  reopen((m) => (m.privacy = { available: false, stats: null }));
  await card("豆包");
  expect(screen.queryByRole("dialog")).toBeNull();
});

test("帮助页显示客服和交流群，过期的二维码不显示", async () => {
  mock.contact!.groups.push({
    name: "旧群",
    number: "20000",
    qr: { kind: "group", image_url: "https://example.com/old.png", expires_at: 1 },
  });
  fireEvent.click(await screen.findByRole("button", { name: "帮助" }));
  const support = await screen.findByRole("region", { name: "联系客服" });
  within(support).getByText("example-wechat");
  within(support).getByAltText("客服微信二维码");
  expect(within(support).queryByText("客服电话")).toBeNull();
  click(support, "在线咨询");
  await waitFor(() => expect(count("open_support")).toBe(1));

  const groups = screen.getByRole("region", { name: "交流群" });
  expect(within(groups).queryByAltText("旧群二维码")).toBeNull();
  within(groups).getByText("群号 20000");
  // 图片加载失败（比如断网）时有文字说明
  fireEvent.error(within(groups).getByAltText("AIDock 交流一群二维码"));
  within(groups).getByText(/二维码加载失败/);
});

test("工具页顶部显示交流群和客服二维码，点一下放大", async () => {
  await card("豆包");
  fireEvent.click(await screen.findByRole("button", { name: /^交流群/ }));
  const group = screen.getByRole("dialog", { name: "AIDock 交流一群" });
  within(group).getByAltText("交流群二维码");
  within(group).getByText("群号 10000");
  click(group, "关闭");
  fireEvent.click(screen.getByRole("button", { name: /^客服/ }));
  within(screen.getByRole("dialog", { name: "联系客服" })).getByText("客服微信 example-wechat");
  click(screen.getByRole("dialog"), "关闭");

  // 后台改了配置：群二维码过期、客服没有二维码时都不显示
  mock.contact = {
    support: { wechat: "example-wechat" },
    groups: [{ name: "旧群", qr: { kind: "group", image_url: "https://example.com/old.png", expires_at: 1 } }],
  };
  await emit("config-changed");
  await waitFor(() => expect(screen.queryByRole("button", { name: /^客服/ })).toBeNull());
  expect(screen.queryByRole("button", { name: /^交流群/ })).toBeNull();
});

test("推荐的工具放在最前面，不重复出现", async () => {
  await card("豆包");
  reopen(() => {
    TOOLS.find((t) => t.id === "doubao")!.featured = true;
    mock = setup(2);
  });
  const top = await screen.findByRole("region", { name: "推荐" });
  within(top).getByRole("article", { name: "豆包" });
  expect(screen.getAllByRole("article", { name: "豆包" })).toHaveLength(1);
  TOOLS.find((t) => t.id === "doubao")!.featured = false;
});

test("设置页可以手动检查更新，切换页面后仍显示正在更新", async () => {
  await card("豆包");
  expect(count("check_update")).toBe(1);
  fireEvent.click(screen.getByRole("button", { name: "设置" }));
  const about = await screen.findByRole("region", { name: "关于 AIDock" });
  click(about, "检查更新");
  await within(about).findByText("已经是最新版本");
  // 切换页面不会重复检查
  expect(count("check_update")).toBe(2);

  mock.update = { version: "9.0.0", notes: "修复问题", mandatory: false };
  click(about, "检查更新");
  await within(about).findByText("有新版本 9.0.0");
  const banner = screen.getByRole("region", { name: "有新版本" });
  within(banner).getByText("修复问题");
  click(banner, "更新并重启");
  fireEvent.click(screen.getByRole("button", { name: "工具" }));
  const again = screen.getByRole("region", { name: "有新版本" });
  expect(within(again).getByRole<HTMLButtonElement>("button", { name: "正在更新…" }).disabled).toBe(true);
  expect(count("install_update")).toBe(1);
});

test("一直开着时每隔几小时再检查一次更新", async () => {
  await card("豆包");
  mock.update = { version: "9.0.0", notes: null, mandatory: false };
  fireEvent.focus(window);
  expect(count("check_update")).toBe(1);
  const now = vi.spyOn(Date, "now").mockReturnValue(Date.now() + 7 * 3600 * 1000);
  fireEvent.focus(window);
  await screen.findByText("AIDock 有新版本 9.0.0");
  now.mockRestore();
  expect(count("check_update")).toBe(2);
});

test("有严重问题的旧版本会提醒尽快更新", async () => {
  reopen((m) => (m.update = { version: "0.2.0", notes: null, mandatory: true }));
  await screen.findByText("请尽快更新 AIDock 到 0.2.0");
  await card("豆包");
});

test("大小和剩余时间的写法", () => {
  expect(formatSize(5.25 * 1024 * 1024)).toBe("5.3 MB");
  expect(formatSize(918 * 1024 * 1024)).toBe("918 MB");
  expect(formatSize(3213 * 1024 * 1024)).toBe("3.1 GB");
  expect(formatEta(5)).toBe("马上就好");
  expect(formatEta(42)).toBe("约 50 秒");
  expect(formatEta(61)).toBe("约 2 分钟");
});
