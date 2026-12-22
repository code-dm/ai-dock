import { useSyncExternalStore } from "react";
import {
  cancel as cancelJob,
  install,
  quitTool,
  toError,
  uninstall,
  type EngineEvent,
  type ErrorInfo,
  type Installed,
  type Step,
} from "./api";

export type Action = "install" | "update" | "uninstall";

/** 执行前先退出正在运行的应用；force 会丢失没保存的内容，要用户明确同意 */
export type Quit = "ask" | "force" | null;

export interface Progress {
  /** quit：更新或卸载前先退出正在运行的应用 */
  step: Step | "quit";
  download: { what: string; downloaded: number; total: number | null } | null;
  /** 字节每秒；刚开始下载时还算不出来 */
  speed: number | null;
  cancellable: boolean;
}

export type TaskState =
  | { phase: "queued"; action: Action; quit: Quit }
  | { phase: "running"; action: Action; progress: Progress; cancelling: boolean }
  | { phase: "done"; action: Action; result: Installed | null; warnings: string[] }
  | { phase: "failed"; action: Action; error: ErrorInfo };

export type TaskMap = Readonly<Record<string, TaskState>>;

const START: Progress = {
  step: "check-dependencies",
  download: null,
  speed: null,
  cancellable: false,
};

/** 计算下载速度时参考最近几秒的数据，避免数字跳动 */
const SPEED_WINDOW_MS = 5000;

/** 安装与卸载队列：引擎同一时间只能做一件事，后面点的依次排队。 */
export class TaskQueue {
  private tasks: TaskMap = {};
  private order: string[] = [];
  private pumping = false;
  private listeners = new Set<() => void>();

  /** 每个任务结束后调用，用来刷新工具状态 */
  constructor(private onSettled: () => Promise<void> | void) {}

  subscribe = (fn: () => void) => {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  };

  snapshot = () => this.tasks;

  /** 是否有任务在进行或排队 */
  busy = () => this.pumping;

  /** `quit`：先退出这个应用再执行 */
  add(id: string, action: Action, quit: Quit = null) {
    const phase = this.tasks[id]?.phase;
    if (phase === "queued" || phase === "running") return;
    this.set(id, { phase: "queued", action, quit });
    this.order.push(id);
    void this.pump();
  }

  /** 排队中的直接移除；正在下载的通知后端停止。 */
  async cancel(id: string) {
    const t = this.tasks[id];
    if (t?.phase === "queued") {
      this.order = this.order.filter((x) => x !== id);
      this.dismiss(id);
    } else if (t?.phase === "running" && t.progress.cancellable) {
      this.set(id, { ...t, cancelling: true });
      const accepted = await cancelJob().catch(() => false);
      const now = this.tasks[id];
      if (!accepted && now?.phase === "running") this.set(id, { ...now, cancelling: false });
    }
  }

  /** 清除结果提示 */
  dismiss(id: string) {
    const { [id]: _, ...rest } = this.tasks;
    this.tasks = rest;
    this.emit();
  }

  private set(id: string, t: TaskState) {
    this.tasks = { ...this.tasks, [id]: t };
    this.emit();
  }

  private emit() {
    this.listeners.forEach((fn) => fn());
  }

  private async pump() {
    if (this.pumping) return;
    this.pumping = true;
    try {
      for (let id = this.order.shift(); id !== undefined; id = this.order.shift()) {
        const t = this.tasks[id];
        await this.run(id, t.action, t.phase === "queued" ? t.quit : null);
      }
    } finally {
      this.pumping = false;
      this.emit();
    }
  }

  private async run(id: string, action: Action, quit: Quit) {
    const warnings: string[] = [];
    let samples: { at: number; bytes: number }[] = [];
    const progress = quit ? { ...START, step: "quit" as const } : START;
    this.set(id, { phase: "running", action, progress, cancelling: false });

    const on = (e: EngineEvent) => {
      const t = this.tasks[id];
      if (t?.phase !== "running") return;
      if (e.kind === "warning") {
        warnings.push(e.message);
        return;
      }
      if (e.kind === "step") {
        samples = [];
        const cancellable =
          action !== "uninstall" && (e.step === "check-dependencies" || e.step === "download");
        const progress = { step: e.step, download: null, speed: null, cancellable };
        // 取消请求来晚了、已经开始安装时，不能一直显示“正在取消”
        this.set(id, { ...t, progress, cancelling: t.cancelling && cancellable });
        return;
      }
      const now = performance.now();
      // 换了一个文件，或者从头重新下载
      if (samples.length && e.downloaded < samples[samples.length - 1].bytes) samples = [];
      samples.push({ at: now, bytes: e.downloaded });
      samples = samples.filter((s) => now - s.at <= SPEED_WINDOW_MS);
      const elapsed = now - samples[0].at;
      const speed =
        elapsed >= 1000 ? ((e.downloaded - samples[0].bytes) / elapsed) * 1000 : t.progress.speed;
      const { what, downloaded, total } = e;
      this.set(id, {
        ...t,
        progress: {
          step: t.progress.step,
          download: { what, downloaded, total },
          speed,
          cancellable: total !== null && downloaded < total,
        },
      });
    };

    try {
      if (quit) await quitTool(id, quit === "force");
      const result = action === "uninstall" ? await uninstall(id, on) : await install(id, on);
      await this.settled();
      this.set(id, { phase: "done", action, result: result ?? null, warnings });
    } catch (e) {
      const error = toError(e);
      await this.settled();
      // 用户自己取消的不算出错
      if (error.kind === "cancelled") this.dismiss(id);
      else this.set(id, { phase: "failed", action, error });
    }
  }

  private async settled() {
    try {
      await this.onSettled();
    } catch {
      // 刷新状态失败不影响任务结果
    }
  }
}

export const useTasks = (q: TaskQueue) => useSyncExternalStore(q.subscribe, q.snapshot);
export const useBusy = (q: TaskQueue) => useSyncExternalStore(q.subscribe, q.busy);
