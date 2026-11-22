import { t } from "../i18n";
import type { ReactNode } from "react";

/** 状态栏（照 design 的 footer.statusbar：纯 span + .progress + .sep + .spacer）。 */
export function Statusbar({
  left = <span>{t("就绪")}</span>,
  right = <span>{t("音橱 0.1.0 · Music Shelf")}</span>,
}: {
  left?: ReactNode;
  right?: ReactNode;
}) {
  return (
    <footer className="statusbar">
      {left}
      <span className="spacer" />
      {right}
    </footer>
  );
}