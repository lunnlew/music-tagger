import { useQuery } from "@tanstack/react-query";
import { Link, useLocation } from "react-router-dom";
import { countsApi, jobsApi } from "../api/client";
import { t } from "../i18n";
import { useLibrary } from "../state/library";
import { RAIL_GROUPS } from "./railNav";

/** 左栏 = 唯一导航（2026-11-26 统一）。
 *
 * 规则：
 * - 一个页面只在这里出现一次，页面内部不再有第二套导航。
 * - 设置的各个分区也在这里列出（通用 / 自动化 / 数据源 / 调优 / 库与根），
 *   设置页自己不再画子导航——同一份子导航在 5 个页面重复出现，
 *   而且它把「导入导出」反向指回左栏已有的 /import。
 * - 条目数据在 `./railNav`（单一来源），这里只负责画与算激活态。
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
        {RAIL_GROUPS.map((g) => (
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
