import { useQuery } from "@tanstack/react-query";
import { Link, useLocation } from "react-router-dom";
import { countsApi, jobsApi } from "../api/client";
import { t } from "../i18n";
import { useLibrary } from "../state/library";

/** 曲库导航：8 个页面（方向 A「工作站」：左栏只放可操作的导航，不放状态展示）。 */
const LIB_ITEMS = [
  { to: "/library", label: "全部曲目", icon: "M4 19V6a2 2 0 0 1 2-2h9l5 5v10a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2Z", count: (c: { total: number } | undefined) => c?.total },
  { to: "/organize", label: "整理归档", icon: "M3 7h7l2 3h9v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z" },
  { to: "/import", label: "导入导出", icon: "M12 3v10m0 0 4-4m-4 4-4-4M4 17v3h16v-3" },
  { to: "/history", label: "历史版本", icon: "M3 12a9 9 0 1 0 3-6.7M3 5v5h5" },
  { to: "/trash", label: "回收区", icon: "M4 7h16M9 7V5h6v2M6 7l1 13h10l1-13" },
  { to: "/jobs", label: "任务", icon: "M4 5h16M4 12h16M4 19h10" },
  { to: "/logs", label: "日志", icon: "M4 5h16v14H4zM8 9h8M8 13h5" },
  { to: "/settings", label: "设置", icon: "M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6Zm7.4 0a1.7 1.7 0 1 0 .3 1.9l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.9-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1-1.5 1.7 1.7 0 0 0-1.9.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.9 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1 1.7 1.7 0 0 0-.3-1.9l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.9.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.9-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.9V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1Z" },
];

/**
 * 左栏（方向 A「工作站」）：库名头卡 + 曲库导航。
 *
 * 设计决策（用户确认 2026-11-26）：「处理流程」四步不再占常驻导航块——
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

      {LIB_ITEMS.map((it) => {
        const active = loc.pathname === it.to || loc.pathname.startsWith(it.to + "/");
        const cnt = it.count ? it.count(c) : undefined;
        return (
          <Link key={it.to} to={it.to} className={`rail-item${active ? " on" : ""}`}>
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
    </aside>
  );
}
