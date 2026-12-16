import type { ReactNode } from "react";
import { ErrorBoundary } from "./ErrorBoundary";
import { MobileActionBar } from "./MobileActionBar";
import { StageRail } from "./StageRail";
import { Topbar } from "./Topbar";

/**
 * 统一外壳（设计稿 R0）。
 *
 * 骨架：顶栏 44px │ 左栏 │ 主区 │ 右抽屉；底栏 28px。
 * 页面只管中间那块（.shell-main 内部：视图 tabs / 待办条 / 操作行 / 表格）。
 */
export function AppShell({
  children,
  rail = true,
  statusLeft,
  statusRight,
  drawer,
  barRight,
  search,
  mobileBar,
  mobileBarLabel,
  mainClassName,
}: {
  children: ReactNode;
  /** 顶栏搜索框 */
  search?: { value: string; onChange: (v: string) => void; placeholder?: string };
  /** 左栏（设置页、登录页不要） */
  rail?: boolean;
  statusLeft?: ReactNode;
  statusRight?: ReactNode;
  /** 右抽屉（跟随选中项） */
  drawer?: ReactNode;
  /** 顶栏右侧的上下文主操作 */
  barRight?: ReactNode;
  /**
   * ≤900px 的固定底部动作栏内容（#216 缺口 2）。只在窄屏可见；
   * 不传则这一页没有动作栏（例如登录页、设置页）。
   * 必须放在状态栏之前，`responsive.css` 的 `.mbar ~ .statusbar` 依赖这个顺序。
   */
  mobileBar?: ReactNode;
  /** 动作栏的无障碍名字（走 t()，不硬编码中文） */
  mobileBarLabel?: string;
  /**
   * 主区类名。
   * 新页面用默认的 grid（视图 tabs / 待办条 / 操作行 / 内容 四行）；
   * 旧页面传 "plain"（单块内容，自己管高度）。
   */
  mainClassName?: string;
}) {
  return (
    <div
      data-testid="app-shell"
      className={`app-shell${rail ? "" : " no-rail"}${statusLeft || statusRight ? "" : " no-status"}${drawer ? " has-drawer" : ""}`}
    >
      <Topbar search={search}>{barRight}</Topbar>
      {rail && <StageRail />}
      <main className={`shell-main${mainClassName ? " " + mainClassName : ""}`}>
        <ErrorBoundary>{children}</ErrorBoundary>
      </main>
      {drawer && (
        <aside className="drawer" data-testid="app-drawer">
          {drawer}
        </aside>
      )}
      {mobileBar && <MobileActionBar label={mobileBarLabel}>{mobileBar}</MobileActionBar>}
      {(statusLeft || statusRight) && (
        <footer className="shell-statusbar">
          {statusLeft}
          <span className="shell-spacer" />
          {statusRight}
        </footer>
      )}
    </div>
  );
}
