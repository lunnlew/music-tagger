import type { ReactNode } from "react";
import { Brand } from "./Brand";
import { WorkbenchNav } from "./WorkbenchNav";
import { NotificationBell } from "./NotificationBell";

const invokeTauri = (cmd: string) =>
  (window as unknown as { __TAURI_INTERNALS__?: { invoke: (c: string) => Promise<unknown> } }).__TAURI_INTERNALS__?.invoke(cmd);
const inTauri = typeof (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__ !== "undefined";

/**
 * 窗口控制走**同源 HTTP**（POST /__app/window/{action}）。
 *
 * 为什么不用 Tauri IPC：桌面端的前端是内嵌服务提供的页面
 * （http://127.0.0.1:18081），不是 Tauri 自己的协议，
 * 那边的 IPC 请求会被 ACL 按来源拒掉 —— 按钮点了毫无反应。
 * 同源请求没有这个问题；Tauri 调用留作回退。
 */
const windowAction = (action: "minimize" | "maximize" | "close") => {
  void fetch(`/__app/window/${action}`, { method: "POST" }).catch(() => {
    if (action === "minimize") void invokeTauri("win_minimize");
    else if (action === "maximize") void invokeTauri("win_maximize");
    else void invokeTauri("win_close");
  });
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