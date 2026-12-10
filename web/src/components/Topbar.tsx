import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import { t } from "../i18n";
import { Brand } from "./Brand";
import { LibrarySwitcher } from "./LibrarySwitcher";
import { NotificationBell } from "./NotificationBell";

const inTauri =
  typeof (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__ !== "undefined";

/**
 * 窗口控制。路线 A 之后桌面端前端由 tauri:// 提供，Tauri 命令可用，优先走它；
 * 兜底走 HTTP 端点，且必须用**绝对**地址（相对路径会打到资源协议上，静默 404）。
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

/**
 * 顶栏：6 个元素（设计稿 R0-a）。
 * 原来的「Library ▾」页面下拉删掉了 —— 页面切换只有左栏一条路径，
 * 两处入口会让人不知道该点哪个。
 */
export function Topbar({
  children,
  search,
}: {
  children?: ReactNode;
  /** 受控搜索框（不传就显示占位，不可输入） */
  search?: { value: string; onChange: (v: string) => void; placeholder?: string };
}) {
  return (
    <header className="topbar shell-topbar" data-tauri-drag-region data-testid="topbar">
      <Brand />
      <LibrarySwitcher />
      {search ? (
        <div className="shell-search">
          <svg className="icon" viewBox="0 0 24 24">
            <circle cx="11" cy="11" r="7" />
            <path d="m20 20-3.5-3.5" />
          </svg>
          <input
            data-testid="topbar-search"
            value={search.value}
            placeholder={search.placeholder ?? t("搜索曲目或功能")}
            aria-label={t("搜索")}
            onChange={(e) => search.onChange(e.target.value)}
          />
          <span className="shell-spacer" />
          <span className="num" style={{ fontSize: "var(--f-xs)" }}>
            Ctrl K
          </span>
        </div>
      ) : (
        // 没有就地过滤的页面：占位态也要能点。样式已经和真输入框一致，
        // 再让它点了没反应只会被当成 bug —— 点它打开同一个命令面板（#1010）。
        <button
          type="button"
          className="shell-search"
          data-testid="topbar-search-open"
          aria-label={t("搜索曲目或功能")}
          onClick={() => window.dispatchEvent(new CustomEvent("mt:cmdk-open"))}
        >
          <svg className="icon" viewBox="0 0 24 24">
            <circle cx="11" cy="11" r="7" />
            <path d="m20 20-3.5-3.5" />
          </svg>
          <span>{t("搜索曲目或功能")}</span>
          <span className="shell-spacer" />
          <span className="num" style={{ fontSize: "var(--f-xs)" }}>
            Ctrl K
          </span>
        </button>
      )}
      <span className="shell-spacer" />
      {children}
      <NotificationBell />
      <Link className="icon-btn" to="/settings" title={t("设置")}>
        <svg className="icon" viewBox="0 0 24 24">
          <circle cx="12" cy="12" r="3" />
          <path d="M19.4 15a1.7 1.7 0 0 0 .3 1.9l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.9-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1A1.7 1.7 0 0 0 9 19.4a1.7 1.7 0 0 0-1.9.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.9 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1A1.7 1.7 0 0 0 4.6 9a1.7 1.7 0 0 0-.3-1.9l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.9.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.9-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.9V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1Z" />
        </svg>
      </Link>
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
