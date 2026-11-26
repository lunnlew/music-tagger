import type { ReactNode } from "react";
import { AppShell } from "./AppShell";
import { Statusbar } from "./Statusbar";

/**
 * 旧页面的外壳（过渡用）。
 *
 * 内部已经换成新外壳 AppShell —— 这样还没重排的页面（设置、匹配、编码…）
 * 也自动获得「顶栏 6 元素 + 左栏 + 底栏」，不会出现新旧两套外壳并存。
 * 新写的页面请直接用 AppShell。
 */
export function AppLayout({
  children,
  barRight,
  statusbar = true,
  statusLeft,
}: {
  children: ReactNode;
  barRight?: ReactNode;
  statusbar?: boolean;
  statusLeft?: ReactNode;
}) {
  return (
    <AppShell
      barRight={barRight}
      statusLeft={statusLeft}
      statusRight={statusbar ? <Statusbar /> : undefined}
      mainClassName="plain"
    >
      {children}
    </AppShell>
  );
}
