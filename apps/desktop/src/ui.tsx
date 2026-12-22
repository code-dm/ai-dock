import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import type { ErrorInfo } from "./api";

// 各工具的官方图标，和安装清单放在一起
const LOGOS = import.meta.glob<string>("../../../recipes/icons/*.png", {
  eager: true,
  query: "?url",
  import: "default",
});

/** 工具图标。在线清单里新加的工具可能还没有内置图标，用名称的第一个字代替。 */
export function Logo({ tool }: { tool: { id: string; name: string } }) {
  const src = LOGOS[`../../../recipes/icons/${tool.id}.png`];
  if (src) return <img className="tile" src={src} alt="" width={42} height={42} />;
  return (
    <span className="tile" aria-hidden="true">
      {[...tool.name][0]}
    </span>
  );
}

const PATHS = {
  tools: "M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM13 13h7v7h-7z",
  doctor: "M3 12h4l3-8 4 16 3-8h4",
  help: "M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18zM9.5 9.5a2.5 2.5 0 1 1 3.5 2.3c-.7.3-1 .8-1 1.7M12 16.8v.1",
  settings: "M4 7h10M18 7h2M4 17h2M10 17h10M16 5v4M8 15v4",
  ok: "M5 12.5l4.5 4.5L19 7.5",
  info: "M12 11v6M12 7v.1M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18z",
  warn: "M12 4L2.8 20h18.4zM12 10v4.5M12 17v.1",
  fail: "M6 6l12 12M18 6L6 18",
  more: "M5.5 12h.1M12 12h.1M18.5 12h.1",
} as const;

export type IconName = keyof typeof PATHS;

export function Icon({ name }: { name: IconName }) {
  return (
    <svg className={`icon icon-${name}`} viewBox="0 0 24 24" aria-hidden="true">
      <path d={PATHS[name]} />
    </svg>
  );
}

/** 对话框。不用 <dialog>：macOS 11 自带的 WebKit 还不支持。 */
export function Dialog(props: {
  title: string;
  icon?: ReactNode;
  children: ReactNode;
  actions: ReactNode;
  onClose: () => void;
}) {
  const box = useRef<HTMLDivElement>(null);
  const titleId = useId();
  const close = useRef(props.onClose);
  close.current = props.onClose;

  useEffect(() => {
    const before = document.activeElement as HTMLElement | null;
    box.current?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") close.current();
      if (e.key !== "Tab" || !box.current) return;
      // 焦点只在对话框内循环
      const items = [...box.current.querySelectorAll<HTMLElement>("button:not(:disabled), summary")];
      if (!items.length) return;
      const edge = e.shiftKey ? items[0] : items[items.length - 1];
      const at = document.activeElement;
      if (at === edge || !box.current.contains(at) || (e.shiftKey && at === box.current)) {
        e.preventDefault();
        (e.shiftKey ? items[items.length - 1] : items[0]).focus();
      }
    };
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("keydown", onKey);
      before?.focus?.();
    };
  }, []);

  return (
    <div className="overlay" onMouseDown={(e) => e.target === e.currentTarget && props.onClose()}>
      <div
        className="dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        tabIndex={-1}
        ref={box}
      >
        <h2 id={titleId}>
          {props.icon}
          {props.title}
        </h2>
        <div className="dialog-body">{props.children}</div>
        <div className="dialog-actions">{props.actions}</div>
      </div>
    </div>
  );
}

export interface MenuItem {
  label: string;
  danger?: boolean;
  onSelect: () => void;
}

export function Menu({ label, items }: { label: string; items: MenuItem[] }) {
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    root.current?.querySelector<HTMLElement>("[role=menuitem]")?.focus();
    const onDown = (e: MouseEvent) => {
      if (!root.current?.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      const all = [...(root.current?.querySelectorAll<HTMLElement>("[role=menuitem]") ?? [])];
      const i = all.indexOf(document.activeElement as HTMLElement);
      if (e.key === "Escape") {
        setOpen(false);
        root.current?.querySelector("button")?.focus();
      } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        all[(i + (e.key === "ArrowDown" ? 1 : -1) + all.length) % all.length]?.focus();
      }
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  return (
    <div className="menu" ref={root}>
      <button
        className="ghost square"
        aria-label={label}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
      >
        <Icon name="more" />
      </button>
      {open && (
        <div className="menu-list" role="menu">
          {items.map((it) => (
            <button
              key={it.label}
              role="menuitem"
              className={it.danger ? "danger" : ""}
              onClick={() => {
                setOpen(false);
                it.onSelect();
              }}
            >
              {it.label}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

const ADVICE: Partial<Record<ErrorInfo["kind"], string>> = {
  "wont-quit": "确定没有要保存的内容，也可以强制退出它。",
  running:
    "只关闭窗口，它可能还在后台运行。没保存的内容请先保存，然后让 AIDock 帮你退出它。",
  network: "请检查网络后重试，已经下载的部分会保留。也可以到“诊断”页看看是哪里不通。",
};

export function ErrorText({ error }: { error: ErrorInfo }) {
  return (
    <div className="error-text" role="alert">
      <p>{error.message}</p>
      {ADVICE[error.kind] && <p className="muted">{ADVICE[error.kind]}</p>}
      {error.detail && (
        <details>
          <summary>详细信息</summary>
          <pre>{error.detail}</pre>
        </details>
      )}
    </div>
  );
}

export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    // 旧版 WebKit 在应用内不允许使用剪贴板接口
    const el = document.createElement("textarea");
    el.value = text;
    el.style.position = "fixed";
    el.style.opacity = "0";
    document.body.append(el);
    el.select();
    const ok = document.execCommand("copy");
    el.remove();
    return ok;
  }
}
