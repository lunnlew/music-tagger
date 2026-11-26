import { useQuery } from "@tanstack/react-query";
import { Link, useLocation } from "react-router-dom";
import { countsApi, jobsApi } from "../api/client";
import { t } from "../i18n";
import { useLibrary } from "../state/library";

/** 曲库导航（左栏下半部分）：8 个页面，不与阶段流水线混排。 */
const LIB_ITEMS = [
  { to: "/library", label: "全部曲目", icon: "M4 19V6a2 2 0 0 1 2-2h9l5 5v10a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2Z" },
  { to: "/organize", label: "整理归档", icon: "M3 7h7l2 3h9v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z" },
  { to: "/import", label: "导入导出", icon: "M12 3v10m0 0 4-4m-4 4-4-4M4 17v3h16v-3" },
  { to: "/history", label: "历史版本", icon: "M3 12a9 9 0 1 0 3-6.7M3 5v5h5" },
  { to: "/trash", label: "回收区", icon: "M4 7h16M9 7V5h6v2M6 7l1 13h10l1-13" },
  { to: "/jobs", label: "任务", icon: "M4 5h16M4 12h16M4 19h10" },
  { to: "/logs", label: "日志", icon: "M4 5h16v14H4zM8 9h8M8 13h5" },
  { to: "/settings", label: "设置", icon: "M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6Zm7.4 0a1.7 1.7 0 0 0 .3 1.9l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.9-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1-1.5 1.7 1.7 0 0 0-1.9.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.9 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1 1.7 1.7 0 0 0-.3-1.9l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.9.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.9-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.9V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1Z" },
];

/**
 * 左栏：处理流程阶段 + 曲库导航。
 *
 * 设计稿的骨架（SPEC D6「列表中心」）：左栏回答「我在第几步、下一步是什么」，
 * 不是页面导航列表。智能列表（待补标签/待复核…）是「曲库这张表的另一种看法」，
 * 放在表格上方的视图 tabs 里，不占左栏。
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

  const running = (jobs.data?.items ?? []).find((j) => j.status === "running");
  const scanJob = (jobs.data?.items ?? []).find((j) => j.kind === "scan");
  const c = counts.data;
  // 匹配阶段的待办 = 还没被识别（no_match）的曲目；suggested 是识别完待复核的
  const pendingMatch = c?.no_match ?? 0;

  // 当前阶段由路由决定：用户在哪一屏，左栏就指哪一步
  // （只靠 job 状态判断会有歧义：任务跑完了但人还在复核页）
  const currentStage =
    loc.pathname === "/review" ? "review"
    : loc.pathname === "/organize" ? "write"
    : loc.pathname === "/library" ? "match"
    : null;

  const stages = [
    {
      key: "scan",
      title: t("扫描入库"),
      sub: scanJob
        ? scanJob.status === "running"
          ? t("正在扫描…")
          : t("已完成")
        : t("尚未开始"),
      state: scanJob?.status === "running" ? "now" : scanJob ? "done" : "idle",
      count: c?.total ?? 0,
      to: "/library",
    },
    {
      key: "match",
      title: t("匹配识别"),
      sub: running ? t("正在运行 · 已完成") : t("等待扫描完成"),
      state: running ? "now" : "idle",
      count: Math.max(0, pendingMatch),
      to: "/library",
    },
    {
      key: "review",
      title: t("复核确认"),
      sub: t("等待上一阶段"),
      state: "idle",
      count: c?.suggested ?? 0,
      to: "/review",
    },
    {
      key: "write",
      title: t("写入文件"),
      sub: t("可选 · 默认不写"),
      state: "idle",
      count: 0,
      to: "/organize",
    },
  ];

  return (
    <aside className="rail shell-rail">
      <div className="libcard">
        <div className="nm">
          <span className={`dot${current.offline ? " off" : ""}`} />
          {current.name}
        </div>
        <div className="mt num">
          {current.trackCount.toLocaleString("zh-CN")} {t("首")} · {current.roots.length} {t("个根目录")}
        </div>
      </div>

      <div className="rail-title">{t("处理流程")}</div>
      {stages.map((st, i) => (
        <Link
          key={st.key}
          to={st.to}
          className={`stage ${st.state}${st.state === "now" || st.key === currentStage ? " now" : ""}`}
        >
          <span className="ico">{st.state === "done" ? "✓" : i + 1}</span>
          <div>
            <div className="nm">{st.title}</div>
            <div className="sub">{st.sub}</div>
          </div>
          {st.count > 0 && <span className="cnt num">{st.count.toLocaleString("zh-CN")}</span>}
        </Link>
      ))}

      <div className="rail-title">{t("曲库")}</div>
      {LIB_ITEMS.map((it) => {
        const active = loc.pathname === it.to || loc.pathname.startsWith(it.to + "/");
        return (
          <Link key={it.to} to={it.to} className={`rail-item${active ? " on" : ""}`}>
            <svg className="icon" viewBox="0 0 24 24">
              <path d={it.icon} />
            </svg>
            {t(it.label)}
          </Link>
        );
      })}
    </aside>
  );
}
