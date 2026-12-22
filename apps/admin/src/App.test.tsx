import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { Root } from "./App";
import type { Group, Release, Tool } from "./api";

const NOW = Math.floor(Date.now() / 1000);
const CSRF = "csrf-for-test";

interface Call {
  method: string;
  path: string;
  body: unknown;
}

/** 模拟的服务端：没带对 CSRF 令牌的修改请求一律拒绝。 */
let calls: Call[];
let loggedIn: boolean;
let groups: Group[];
let tools: Tool[];
let releases: Release[];

function respond({ method, path, body }: Call): [number, unknown?] {
  const input = body as Record<string, never>;
  if (path === "/login") {
    if (input.password !== "correct-password") {
      return [401, { error: "bad_login", message: "用户名或密码不对" }];
    }
    loggedIn = true;
    return [200, { username: "admin", csrf_token: CSRF }];
  }
  if (!loggedIn) return [401, { error: "unauthorized", message: "请先登录" }];
  switch (`${method} ${path.split("?")[0]}`) {
    case "GET /me":
      return [200, { username: "admin", csrf_token: CSRF }];
    case "GET /overview":
      return [
        200,
        {
          reminders: [
            { kind: "group-qr-expiring", name: "一群", expires_at: NOW + 86400 },
            { kind: "group-qr-expired", name: "二群", expires_at: NOW - 60 },
          ],
          catalog: { version: 3, expires_at: NOW + 90 * 86400 },
        },
      ];
    case "GET /stats":
      return [
        200,
        {
          total: { success: 9, failure: 1, cancelled: 5 },
          tools: [{ tool_id: "chatgpt", success: 9, failure: 1, cancelled: 5 }],
          failures: [{ tool_id: "chatgpt", error_kind: "network", platform: "windows", count: 1 }],
          daily: [{ day: "2026-01-01", success: 9, failure: 1, cancelled: 5 }],
        },
      ];
    case "GET /groups":
      return [200, groups];
    case "GET /tools":
      return [200, tools];
    case "GET /releases":
      return [200, releases];
    case "POST /images":
      return [201, { id: "new.png", url: "https://api.example.com/api/v1/images/new.png" }];
    default:
      return method === "GET" ? [404, { error: "not_found", message: "没有" }] : [204];
  }
}

beforeEach(() => {
  calls = [];
  loggedIn = true;
  groups = [];
  tools = [];
  releases = [];
  window.location.hash = "";
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const raw = init.body;
    const call: Call = {
      method: init.method!,
      path: url.replace("/admin/api", ""),
      body: typeof raw === "string" ? JSON.parse(raw) : raw,
    };
    const headers = init.headers as Record<string, string>;
    if (call.method !== "GET") calls.push(call);
    const csrfOk = call.method === "GET" || call.path === "/login" || headers["X-CSRF-Token"] === CSRF;
    const [status, data] = csrfOk ? respond(call) : [403, { error: "csrf", message: "页面已失效" }];
    return new Response(data === undefined ? null : JSON.stringify(data), { status });
  });
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const type = (label: string, value: string) =>
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
/** Ant Design 会在两个汉字的按钮中间加空格。 */
const button = (name: string, within_: HTMLElement = document.body) =>
  within(within_).getByRole("button", { name: new RegExp(`^(\\S+ )?${[...name].join("\\s?")}$`) });
const open = async (menu: string) =>
  fireEvent.click(await screen.findByRole("menuitem", { name: new RegExp(menu) }));

test("登录：密码不对时提示，正确后进入后台，退出后回到登录页", async () => {
  loggedIn = false;
  render(<Root />);
  await screen.findByLabelText("用户名");
  type("用户名", "admin");
  type("密码", "wrong");
  fireEvent.click(button("登录"));
  await screen.findByText("用户名或密码不对");

  type("密码", "correct-password");
  fireEvent.click(button("登录"));
  await screen.findByRole("heading", { name: "概览" });

  fireEvent.click(button("退出登录"));
  await screen.findByLabelText("用户名");
  expect(calls.at(-1)).toMatchObject({ method: "POST", path: "/logout" });
});

test("登录失效后，任何请求都会回到登录页", async () => {
  render(<Root />);
  await screen.findByRole("heading", { name: "概览" });
  loggedIn = false;
  await open("交流群");
  await screen.findByLabelText("用户名");
});

test("概览：显示二维码到期提醒、成功率和失败原因", async () => {
  render(<Root />);
  await screen.findByText(/“一群”的二维码将在 .* 过期/);
  await screen.findByText(/“二群”的二维码已在 .* 过期/);
  // 9 次成功、1 次失败，取消的不计入
  expect((await screen.findAllByText("90.0%")).length).toBeGreaterThan(0);
  await screen.findByText("网络或下载失败");
});

test("交流群：普通群二维码必须填过期时间", async () => {
  render(<Root />);
  await open("交流群");
  fireEvent.click(await screen.findByRole("button", { name: /新增交流群/ }));
  const dialog = await screen.findByRole("dialog");
  type("名称", "测试群");
  fireEvent.click(within(dialog).getByLabelText("普通群二维码"));
  const file = new File(["x"], "qr.png", { type: "image/png" });
  fireEvent.change(dialog.querySelector("input[type=file]")!, { target: { files: [file] } });
  await within(dialog).findByAltText("二维码");

  fireEvent.click(button("保存", dialog));
  await within(dialog).findByText("普通群二维码必须填写过期时间");
  expect(calls.filter((c) => c.path === "/groups")).toHaveLength(0);

  // 活码不需要
  fireEvent.click(within(dialog).getByLabelText("企业微信活码"));
  fireEvent.click(button("保存", dialog));
  await waitFor(() => expect(calls.at(-1)?.path).toBe("/groups"));
  expect(calls.at(-1)?.body).toEqual({
    name: "测试群",
    number: null,
    platforms: ["macos", "windows"],
    sort: 0,
    qr: { kind: "wecom", image: "new.png", expires_at: null },
  });
});

test("交流群：编辑时保留原来的二维码和过期时间", async () => {
  const qr = { kind: "group" as const, image: "old.png", expires_at: NOW - 60 };
  groups = [
    {
      id: 7,
      name: "旧群",
      number: "10000",
      platforms: ["windows"],
      sort: 2,
      qr,
      qr_image_url: "https://api.example.com/api/v1/images/old.png",
      qr_status: "expired",
    },
  ];
  render(<Root />);
  await open("交流群");
  await screen.findByText("已过期，不再显示");
  fireEvent.click(button("编辑"));
  const dialog = await screen.findByRole("dialog");
  type("名称", "新名字");
  fireEvent.click(button("保存", dialog));
  await waitFor(() => expect(calls).toHaveLength(1));
  expect(calls[0]).toEqual({
    method: "PUT",
    path: "/groups/7",
    body: { name: "新名字", number: "10000", platforms: ["windows"], sort: 2, qr },
  });
});

test("上传：不是 PNG、JPEG、WebP 的文件不会发给服务器", async () => {
  render(<Root />);
  await open("交流群");
  fireEvent.click(await screen.findByRole("button", { name: /新增交流群/ }));
  const dialog = await screen.findByRole("dialog");
  // 绕过 accept 限制，模拟拖入其他文件
  const input = dialog.querySelector<HTMLInputElement>("input[type=file]")!;
  input.accept = "";
  const file = new File(["<svg/>"], "qr.svg", { type: "image/svg+xml" });
  fireEvent.change(input, { target: { files: [file] } });
  await screen.findByText(/只支持 PNG、JPEG、WebP 图片|not a valid|不是有效/);
  expect(calls).toHaveLength(0);
});

test("工具展示：调整顺序和开关后整体保存", async () => {
  const tool = (id: string, name: string | null): Tool => ({
    id,
    name,
    enabled: true,
    featured: false,
    category: null,
    catalog_category: name && "chat",
  });
  tools = [tool("chatgpt", "ChatGPT"), tool("kimi", "Kimi")];
  render(<Root />);
  await open("工具展示");
  fireEvent.click(await screen.findByRole("button", { name: "上移 Kimi" }));
  fireEvent.click(screen.getByRole("switch", { name: "显示 ChatGPT" }));
  fireEvent.click(button("保存"));
  await waitFor(() => expect(calls).toHaveLength(1));
  expect(calls[0].body).toEqual([
    { id: "kimi", enabled: true, featured: false, category: null },
    { id: "chatgpt", enabled: false, featured: false, category: null },
  ]);
});

test("版本发布：粘贴 latest.json 登记，发布前要确认", async () => {
  const platforms = { "windows-x86_64": { url: "https://dl.example.com/a.exe", signature: "sig" } };
  releases = [
    {
      id: 1,
      version: "0.2.0",
      notes: "",
      platforms,
      published: false,
      rollout_percent: 10,
      mandatory: false,
      created_at: NOW,
      published_at: null,
    },
  ];
  render(<Root />);
  await open("版本发布");
  fireEvent.click(await screen.findByRole("button", { name: /登记新版本/ }));
  const dialog = await screen.findByRole("dialog");
  type("latest.json 的内容", "{}");
  fireEvent.click(button("登记", dialog));
  await within(dialog).findByText(/请确认是 latest.json/);
  type("latest.json 的内容", JSON.stringify({ version: "0.3.0", notes: "说明", platforms }));
  fireEvent.click(button("登记", dialog));
  await waitFor(() => expect(calls).toHaveLength(1));
  expect(calls[0].body).toEqual({ version: "0.3.0", notes: "说明", platforms });

  fireEvent.click(button("发布"));
  await screen.findByText("发布 0.2.0？将推送给 10% 的用户。");
  expect(calls).toHaveLength(1);
  fireEvent.click(button("确定"));
  await waitFor(() => expect(calls).toHaveLength(2));
  expect(calls[1]).toEqual({ method: "PATCH", path: "/releases/1", body: { published: true } });
});
