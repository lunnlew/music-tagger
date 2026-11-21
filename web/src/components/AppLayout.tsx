import type { ReactNode } from "react";
import { Appbar } from "./Appbar";
import { Statusbar } from "./Statusbar";

/** 页面外壳：顶栏 + 内容 + 状态栏（设置页不带状态栏）。 */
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
    <>
      <Appbar>{barRight}</Appbar>
      {children}
      {statusbar && <Statusbar left={statusLeft} />}
    </>
  );
}