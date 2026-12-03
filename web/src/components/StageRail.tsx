import { useQuery } from "@tanstack/react-query";
import { Link, useLocation } from "react-router-dom";
import { countsApi, jobsApi } from "../api/client";
import { t } from "../i18n";
import { useLibrary } from "../state/library";

/** 左栏 = 唯一导航（2026-11-26 统一）。
 *
 * 规则：
 * - 一个页面只在这里出现一次，页面内部不再有第二套导航。
 * - 设置的各个分区也在这里列出（通用 / 自动化 / 数据源 / 调优 / 库与根），
 *   设置页自己不再画子导航——同一份子导航在 5 个页面重复出现，
 *   而且它把「导入导出」反向指回左栏已有的 /import。
 */
const GROUPS: { label: string; items: { to: string; label: string; icon: string; testid: string }[] }[] = [
  {
    label: "曲库",
    items: [
      { to: "/library", label: "全部曲目", testid: "rail-library", icon: "M4 19V6a2 2 0 0 1 2-2h9l5 5v10a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2Z" },
      { to: "/review", label: "待复核", testid: "rail-review", icon: "M3 12a9 9 0 1 0 3-6.7M3 5v5h5" },
      { to: "/organize", label: "整理归档", testid: "rail-organize", icon: "M3 7h7l2 3h9v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z" },
      { to: "/gaps", label: "缺口", testid: "rail-gaps", icon: "M12 8v5m0 3h.01M12 3a9 9 0 1 1 0 18 9 9 0 0 1 0-18Z" },
    ],
  },
  {
    // 原设计 §10.1 的「浏览」分组：按维度看同一个曲库。
    // 三个视图都落在曲库页（?view=），不是独立页面。
    label: "浏览",
    items: [
      { to: "/library?view=artists", label: "艺术家", testid: "rail-artists", icon: "M12 8a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7Zm-7 12c0-3.5 3-6 7-6s7 2.5 7 6" },
      { to: "/library?view=albums", label: "专辑", testid: "rail-albums", icon: "M12 20a8 8 0 1 0 0-16 8 8 0 0 0 0 16Zm0-5.5a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5Z" },
      { to: "/library?view=folders", label: "文件夹", testid: "rail-folders", icon: "M3 7h7l2 3h9v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z" },
    ],
  },
  {
    label: "数据",
    items: [
      { to: "/import", label: "导入导出", testid: "rail-import", icon: "M12 3v10m0 0 4-4m-4 4-4-4M4 17v3h16v-3" },
      { to: "/history", label: "历史版本", testid: "rail-history", icon: "M3 12a9 9 0 1 0 3-6.7M3 5v5h5" },
      { to: "/trash", label: "回收区", testid: "rail-trash", icon: "M4 7h16M9 7V5h6v2M6 7l1 13h10l1-13" },
    ],
  },
  {
    // 「任务」「日志」原来单独一组，合并进「数据」减少分组层级
    label: "工具",
    items: [
      { to: "/jobs", label: "任务", testid: "rail-jobs", icon: "M4 6h16M4 12h16M4 18h10" },
      { to: "/logs", label: "日志", testid: "rail-logs", icon: "M4 5h16v14H4zM8 9h8M8 13h5" },
    ],
  },
  {
    // 设置的各个分区在设置页内部切换（同一套 tabs 视觉），
    // 左栏只留一个入口 —— 否则同一个功能在两处出现。
    label: "设置",
    items: [
      { to: "/settings", label: "设置", testid: "rail-settings", icon: "M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6Zm7.4 0a1.7 1.7 0 0 0 .3 1.9l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.9-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1-1.5 1.7 1.7 0 0 0-1.9.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0-.3-1.9 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1 1.7 1.7 0 0 0-.3-1.9l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.9.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.9-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.9V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1Z" },
    ],
  },
];

/**
 * 左栏（方向 A「表格台」）：库名头卡 + 分组导航（图标 + 计数）。
 *
 * 设计决策（用户确认 2026-11-26）：「处理流程」阶段块不占常驻导航——
 * 它是状态展示不是可操作项，混在导航里显杂乱。进度归任务条，
 * 待复核数归视图 tabs，库计数归头卡。左栏全部是可点击导航。
 */
export function StageRail() {
  const { current } = useLibrary();
  const loc = useLocation();

  const counts = useQuery({
    queryKey: ["counts", current.id],
    queryFn: () => countsApi.get(current.id),
    enabled: current.id > 0,
    retry: 0,
  });
  const jobs = useQuery({
    queryKey: ["jobs", "rail"],
    queryFn: () => jobsApi.list(),
    enabled: current.id > 0,
    retry: 0,
    refetchInterval: 15_000,
  });

  const runningCount = (jobs.data?.items ?? []).filter((j) => j.status === "running").length;
  const c = counts.data;
  // #481 现象 3 / 验收 1：库卡三个数字与曲库页徽标、底栏读同一份 counts。
  // counts 还没回来时写「—」而不是 0：未知不等于 0，
  // 否则「侧栏 0 待补」会和已经到达的徽标「待补标签 16」同屏打架。
  const fmt = (n: number | undefined) => (n === undefined ? "—" : n.toLocaleString("zh-CN"));

  return (
    <aside className="rail shell-rail" data-testid="stage-rail">
      <div className="libcard">
        <div className="nm">
          <span className={`dot${current.offline ? " off" : ""}`} />
          {current.name}
        </div>
        {/* 库卡收成一行：三格统计 + 根目录提示堆在一起太花，数字并排就够 */}
        <div className="libcard-row">
          <span className="st">
            <b className="num" data-testid="rail-count-total">{fmt(c?.total)}</b>
            <i>{t("曲目")}</i>
          </span>
          <span className="st">
            <b className="num warn" data-testid="rail-count-missing">{fmt(c?.missing)}</b>
            <i>{t("待补")}</i>
          </span>
          <span className="st">
            <b className="num ok" data-testid="rail-count-recognized">
              {fmt(c === undefined ? undefined : Math.max(0, c.total - c.missing - c.no_match))}
            </b>
            <i>{t("已识别")}</i>
          </span>
        </div>
      </div>

      <nav className="rail-nav" data-testid="rail-nav">
        {GROUPS.map((g) => (
          <div className="rail-group" key={g.label}>
            <div className="rail-label">{t(g.label)}</div>
            {g.items.map((it) => {
              const [pathPart, queryPart] = it.to.split("?");
              const active = queryPart
                ? loc.pathname === pathPart && loc.search.includes(queryPart)
                : (loc.pathname === pathPart || loc.pathname.startsWith(pathPart + "/")) && !loc.search.includes("view=");
              const cnt = it.to === "/library" && c ? c.total : undefined;
              return (
                <Link key={it.to} to={it.to} data-testid={it.testid} className={`rail-item${active ? " on" : ""}`}>
                  <svg className="icon" viewBox="0 0 24 24">
                    <path d={it.icon} />
                  </svg>
                  {t(it.label)}
                  {typeof cnt === "number" && cnt > 0 && (
                    <span className="cnt num">{cnt.toLocaleString("zh-CN")}</span>
                  )}
                  {it.to === "/jobs" && runningCount > 0 && (
                    <span className="cnt running num">{runningCount} ▸</span>
                  )}
                </Link>
              );
            })}
          </div>
        ))}
      </nav>
    </aside>
  );
}
