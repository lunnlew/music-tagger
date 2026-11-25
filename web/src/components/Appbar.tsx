import type { ReactNode } from "react";
import { Brand } from "./Brand";
import { WorkbenchNav } from "./WorkbenchNav";
import { NotificationBell } from "./NotificationBell";

const inTauri = typeof (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__ !== "undefined";

/**
 * 窗口控制。
 *
 * 路线 A 之后桌面端的前端由 Tauri 协议提供（tauri://localhost），
 * **Tauri 命令是可用的**，优先走它。
 *
 * 兜底走 HTTP 端点（POST /__app/window/{action}），且必须用**绝对**地址 ——
 * 相对路径会打到资源协议上，静默 404（按钮点了没反应，就是这么来的）。
 */
const apiBase = () =>
  (window as unknown as { __MT_BASE__?: string }).__MT_BASE__ ??
  (inTauri ? "http://127.0.0.1:18081" : "");

const postWindowAction = (action: string) => {
  void fetch(`${apiBase()}/__app/window/${action}`, { method: "POST" }).catch(() => {});
};

const windowAction = (action: "minimize" | "maximize" | "close") => {
  const internals = (
    window as unknown as {
      __TAURI_INTERNALS__?: { invoke: (c: string) => Promise<unknown> };
    }
  ).__TAURI_INTERNALS__;
  if (internals?.invoke) {
    internals.invoke(`win_${action}`).catch(() => postWindowAction(action));
    return;
  }
  postWindowAction(action);
};

/** 顶栏：品牌 + 动作槽位（按钮由页面自己放）。 */
export function Appbar({ children }: { children?: ReactNode }) {
  return (
    <header className="appbar" data-tauri-drag-region>
      <Brand />
      <WorkbenchNav />
      {children}
      <NotificationBell />
      {inTauri && (
        <div className="win-controls">
          <button aria-label="最小化" onClick={() => windowAction("minimize")}>
            <svg width="12" height="12" viewBox="0 0 12 12"><path d="M2 6h8" stroke="currentColor" strokeWidth="1.2"/></svg>
          </button>
          <button aria-label="最大化" onClick={() => windowAction("maximize")}>
            <svg width="12" height="12" viewBox="0 0 12 12"><rect x="2.5" y="2.5" width="7" height="7" fill="none" stroke="currentColor" strokeWidth="1.2"/></svg>
          </button>
          <button className="close" aria-label="关闭" onClick={() => windowAction("close")}>
            <svg width="12" height="12" viewBox="0 0 12 12"><path d="M3 3l6 6M9 3l-6 6" stroke="currentColor" strokeWidth="1.2"/></svg>
          </button>
        </div>
      )}
    </header>
  );
}