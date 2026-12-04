import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import { AppShell } from "./AppShell";
import { t, useLang } from "../i18n";


type Active = "general" | "automation" | "sources" | "tuning" | "library";
/** 设置分区（内部二级切换用）。
 *  不含「导入导出」——它是左栏的一级入口，放到这里就是内部页面反向引用外部菜单。 */
const ITEMS: [Active, string, ReactNode][] = [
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
];

/** 设置分区对应的页面名（h1 / document.title 同一套名字）。 */
const SECTION_TITLE: Record<Active, string> = {
  general: "通用设置",
  automation: "自动化设置",
  sources: "数据源设置",
  tuning: "调优设置",
  library: "库与根",
};



/** 设置页共用壳：顶栏与左栏由 AppShell 出（导航唯一），这里只给内容区。
 *  原来的 snav 二级导航已删：同一份导航在 5 个设置页重复，且把「导入导出」反向指回左栏。 */
export function SettingsShell({
  active,
  rightExtra,
  children,
  meta,
}: {
  active: Active;
  rightExtra?: ReactNode;
  children: ReactNode;
  /** 顶栏右侧的一行系统信息（版本 · 可写 · 数据目录）。以前是底部一整块说明卡。 */
  meta?: ReactNode;
}) {
  const lang = useLang();
  return (
    <AppShell
      mainClassName="plain"
      barRight={
        <>
          <Link className="btn btn-ghost" to="/library" style={{ textDecoration: "none" }}>
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
              <path d="m14 6-6 6 6 6" />
            </svg>
            {t("曲库", lang)}
          </Link>
          {rightExtra}
        </>
      }
    >

      {/* #486 验收 3：设置页没有视觉页标题（导航在顶栏/左栏），h1 只给读屏；
          每个分区一个页面名，与 document.title 一致。 */}
      <h1 className="visually-hidden" data-testid="settings-h1" data-settings-section={active}>
        {t(SECTION_TITLE[active], lang)}
      </h1>
      <div className="shell shell-settings">
        {/* 设置页不再有自己的二级导航：
            同一份子导航在 5 个设置页里重复出现，而且它把「导入导出」指回左栏已有的
            /import，等于内部页面反向引用外部菜单。导航只留左栏一处。 */}
        <main className="panel panel-solid">
          {/* 内部二级切换：与曲库页的视图 chips 同一套视觉语言。 */}
          <div className="viewtabs">
            <div className="tabs">
              {ITEMS.map(([key, label, icon]) => (
                <Link
                  key={key}
                  to={key === "general" ? "/settings" : `/settings-${key}`}
                  className={`vtab${key === active ? " on" : ""}`}
                  style={{ textDecoration: "none" }}
                >
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} strokeLinecap="round" strokeLinejoin="round" style={{ width: 14, height: 14 }}>
                    {icon}
                  </svg>
                  {t(label, lang)}
                </Link>
              ))}
            </div>
            {/* 系统信息压成一行，不再用底部大卡片占掉半个屏幕 */}
            {meta && <span className="set-meta">{meta}</span>}
          </div>
          <div className="form-body">{children}</div>
        </main>
      </div>
    </AppShell>
  );
}