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



/** 设置页共用壳：顶栏与左栏由 AppShell 出（导航唯一），这里只给内容区。
 *  原来的 snav 二级导航已删：同一份导航在 5 个设置页重复，且把「导入导出」反向指回左栏。 */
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

      <div className="shell shell-settings">
        {/* 设置页不再有自己的二级导航：
            同一份子导航在 5 个设置页里重复出现，而且它把「导入导出」指回左栏已有的
            /import，等于内部页面反向引用外部菜单。导航只留左栏一处。 */}
        <main className="panel panel-solid">
          {/* 内部二级切换：与曲库页的视图 chips 同一套视觉语言，
              不再是左侧子导航（同一份子导航在 5 个页面重复出现）。 */}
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
          </div>
          <div className="form-body">{children}</div>
          {/* 信息卡并入内容流，不再单独占一栏：
              原来 196 + 内容 + 300 三栏，加上全局左栏，1440 屏里表单只剩 420px，
              标签列还要塞说明文字，被挤成窄条。 */}
          {aside && <div className="form-body form-body-aside">{aside}</div>}
        </main>
      </div>
    </AppShell>
  );
}