import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import { Appbar } from "./Appbar";
import { t, useLang } from "../i18n";

const ITEMS: [string, string, ReactNode][] = [
  [
    "general",
    "通用",
    <><circle cx="12" cy="12" r="3" /><path d="M12 3v3M12 18v3M3 12h3M18 12h3" /></>,
  ],
  [
    "automation",
    "自动化",
    <><path d="m12 3 1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9Z" /></>,
  ],
  [
    "sources",
    "数据源",
    <><circle cx="12" cy="12" r="8" /><path d="M4 12h16M12 4a14 14 0 0 1 0 16M12 4a14 14 0 0 0 0 16" /></>,
  ],
  [
    "tuning",
    "调优",
    <><path d="M12 3v18M3 12h18" /><circle cx="12" cy="12" r="3" /></>,
  ],
  [
    "library",
    "库与根",
    <><path d="M4 19V6a2 2 0 0 1 2-2h9l5 5v10a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2Z" /></>,
  ],
  [
    "import",
    "导入导出",
    <><path d="M12 3v12" /><path d="m7 10 5 5 5-5" /><path d="M5 21h14" /></>,
  ],
];

type Active = "general" | "automation" | "sources" | "tuning" | "library";

/** 设置页共用壳：appbar + snav 侧栏 + 主表单 + 可选右栏（照 design/settings-*.html）。 */
export function SettingsShell({
  active,
  rightExtra,
  children,
  aside,
}: {
  active: Active;
  rightExtra?: ReactNode;
  children: ReactNode;
  aside?: ReactNode;
}) {
  const lang = useLang();
  return (
    <>
      <Appbar>
        <Link className="btn btn-ghost" to="/library" style={{ textDecoration: "none" }}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
            <path d="m14 6-6 6 6 6" />
          </svg>
          {t("曲库", lang)}
        </Link>
        <div style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>{t("设置", lang)}</div>
        <div className="spacer" />
        {rightExtra}
      </Appbar>

      <div className="shell shell-settings">
        <aside className="panel">
          <nav className="snav">
            <div className="snav-title">{t("设置", lang)}</div>
            {ITEMS.map(([key, label, icon]) => (
              <Link
                className={key === active ? "on" : ""}
                key={key}
                to={key === "import" ? "/import" : key === "general" ? "/settings" : `/settings-${key === "library" ? "library" : key}`}
                style={{ display: "flex", alignItems: "center", gap: 8 }}
              >
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} strokeLinecap="round" strokeLinejoin="round">
                  {icon}
                </svg>
                {t(label, lang)}
              </Link>
            ))}
          </nav>
        </aside>
        <main className="panel panel-solid">
          <div className="form-body">{children}</div>
        </main>
        {aside && <aside className="panel">{aside}</aside>}
      </div>
    </>
  );
}