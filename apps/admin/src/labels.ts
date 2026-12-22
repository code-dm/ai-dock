import dayjs from "dayjs";
import type { Category, Counts, EventAction, Platform, QrKind, Reminder } from "./api";

export const PLATFORMS: Record<Platform, string> = { macos: "macOS", windows: "Windows" };
export const CATEGORIES: Record<Category, string> = {
  chat: "对话助手",
  office: "办公助手",
  coding: "编程工具",
};
export const QR_KINDS: Record<QrKind, string> = {
  wecom: "企业微信活码",
  personal: "个人号二维码",
  group: "普通群二维码",
};
export const ACTIONS: Record<EventAction, string> = {
  install: "安装",
  update: "更新",
  uninstall: "卸载",
};
const ERRORS: Record<string, string> = {
  running: "应用正在运行",
  network: "网络或下载失败",
  space: "磁盘空间不够",
  busy: "另一个安装正在进行",
  signature: "签名校验不通过",
  unsupported: "系统不支持",
  other: "其他",
};
const AUDIT: Record<string, string> = {
  "login.success": "登录",
  "login.failed": "登录失败",
  "login.locked": "登录失败次数过多，已锁定",
  logout: "退出登录",
  "admin.create": "创建管理员",
  "password.change": "修改密码",
  "password.reset": "用命令重置密码",
  "support.update": "修改客服信息",
  "image.upload": "上传图片",
  "group.create": "新增交流群",
  "group.update": "修改交流群",
  "group.delete": "删除交流群",
  "tools.update": "修改工具展示",
  "release.create": "登记版本",
  "release.update": "修改版本",
  "release.delete": "删除版本",
};

export const errorLabel = (kind: string) => ERRORS[kind] ?? kind;
export const auditLabel = (action: string) => AUDIT[action] ?? action;
export const categoryLabel = (c: string | null) => (c && CATEGORIES[c as Category]) || c || "未知";
export const options = <K extends string>(labels: Record<K, string>) =>
  (Object.entries(labels) as [K, string][]).map(([value, label]) => ({ value, label }));

export const formatTime = (unixSeconds: number) =>
  dayjs.unix(unixSeconds).format("YYYY-MM-DD HH:mm");

/** 成功率 = 成功 / (成功 + 失败)，用户自己取消的不算。 */
export function successRate({ success, failure }: Counts): string {
  const n = success + failure;
  return n ? `${((success / n) * 100).toFixed(1)}%` : "—";
}

export function reminderText(r: Reminder): { level: "error" | "warning"; text: string } {
  switch (r.kind) {
    case "group-qr-expired":
      return {
        level: "error",
        text: `交流群“${r.name}”的二维码已在 ${formatTime(r.expires_at)} 过期，客户端已不再显示，请上传新的`,
      };
    case "group-qr-expiring":
      return {
        level: "warning",
        text: `交流群“${r.name}”的二维码将在 ${formatTime(r.expires_at)} 过期，请尽快更换`,
      };
    case "catalog-missing":
      return { level: "error", text: "服务器上没有工具清单，请上传已签名的 catalog.json" };
    case "catalog-expired":
      return {
        level: "error",
        text: `工具清单已在 ${formatTime(r.expires_at)} 过期，客户端会拒绝使用，请重新签名并上传`,
      };
    case "catalog-expiring":
      return {
        level: "warning",
        text: `工具清单将在 ${formatTime(r.expires_at)} 过期，请尽快重新签名并上传`,
      };
  }
}
