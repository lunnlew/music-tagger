import type { ReactNode } from "react";
import { Brand } from "./Brand";
import { WorkbenchNav } from "./WorkbenchNav";
import { NotificationBell } from "./NotificationBell";

/** 顶栏：品牌 + 动作槽位（按钮由页面自己放）。 */
export function Appbar({ children }: { children?: ReactNode }) {
  return (
    <header className="appbar">
      <Brand />
      <WorkbenchNav />
      {children}
      <NotificationBell />
    </header>
  );
}