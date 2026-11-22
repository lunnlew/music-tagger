import type { ReactNode } from "react";
import { Brand } from "./Brand";
import { WorkbenchNav } from "./WorkbenchNav";
import { NotificationBell } from "./NotificationBell";

const invokeTauri = (cmd: string) =>
  (window as unknown as { __TAURI_INTERNALS__?: { invoke: (c: string) => Promise<unknown> } }).__TAURI_INTERNALS__?.invoke(cmd);
const inTauri = typeof (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__ !== "undefined";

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
          <button aria-label="最小化" onClick={() => invokeTauri("win_minimize")}>
            <svg width="12" height="12" viewBox="0 0 12 12"><path d="M2 6h8" stroke="currentColor" strokeWidth="1.2"/></svg>
          </button>
          <button aria-label="最大化" onClick={() => invokeTauri("win_maximize")}>
            <svg width="12" height="12" viewBox="0 0 12 12"><rect x="2.5" y="2.5" width="7" height="7" fill="none" stroke="currentColor" strokeWidth="1.2"/></svg>
          </button>
          <button className="close" aria-label="关闭" onClick={() => invokeTauri("win_close")}>
            <svg width="12" height="12" viewBox="0 0 12 12"><path d="M3 3l6 6M9 3l-6 6" stroke="currentColor" strokeWidth="1.2"/></svg>
          </button>
        </div>
      )}
    </header>
  );
}