import { t } from "../i18n";
import type { ReactNode } from "react";

/** 底栏：进度一句话 + 右侧统计（设计稿 R0-e：进度要带动作）。 */
export function Statusbar({
  left = <span>{t("就绪")}</span>,
  right = <span>{t("音橱 · Music Shelf")}</span>,
}: {
  left?: ReactNode;
  right?: ReactNode;
}) {
  return (
    <footer className="shell-statusbar">
      {left}
      <span className="shell-spacer" />
      {right}
    </footer>
  );
}
