import { useEffect, useState } from "react";
import { Link } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { t } from "../../i18n";
import { jobsApi, pipelineApi, type JobRow } from "../../api/client";
import { canResumeJob } from "../jobs/jobResume";
import { drawerJobs } from "./jobDrawerRows";

/**
 * 任务抽屉：右下角浮层，不离开当前页面就能看进度。
 * 之前必须跳 /jobs，一有任务就丢失浏览位置。
 */
export function JobDrawer() {
  const [open, setOpen] = useState(false);
  const qc = useQueryClient();

  const q = useQuery({
    queryKey: ["jobs", "drawer"],
    queryFn: jobsApi.list,
    refetchInterval: open ? 3000 : 8000,
    retry: 0,
  });

  const pipe = useQuery({
    queryKey: ["pipeline"],
    queryFn: () => pipelineApi.state(),
    refetchInterval: 15000,
    retry: 0,
  });
  const stageLabel = (() => {
    const st = pipe.data;
    if (!st) return null;
    if (st.manual) {
      const m: Record<string, string> = { fp: "指纹", scrape: "刮削", tags: "标签" };
      return `锁定阶段：${m[st.stage] ?? st.stage}`;
    }
    return "自动轮换（指纹 / 刮削 / 标签）";
  })();
  const scopeQ = useQuery({
    queryKey: ["scope"],
    queryFn: () => pipelineApi.scope(),
    refetchInterval: 30000,
    retry: 0,
  });
  const [scopeDraft, setScopeDraft] = useState<string | null>(null);
  useEffect(() => {
    if (scopeDraft === null && scopeQ.data) setScopeDraft(scopeQ.data.prefix);
  }, [scopeQ.data, scopeDraft]);
  const saveScope = async (value: string) => {
    try {
      await pipelineApi.setScope(value);
      void scopeQ.refetch();
    } catch {
      /* 抽屉是辅助信息，失败不打断 */
    }
  };
  // #966：抽屉只露 6 行，但 `running` 的那条**不能被挤掉**（长时间扫描期间又跑过几次
  // 刮削 / 入库时它就不在前 6 条里了，用户既看不到也点不到暂停/取消）；被折叠掉的行数
  // 显示成「还有 N 个任务」，别让人以为任务就剩这些。口径见 `jobDrawer.ts`。
  const allJobs = q.data?.items ?? [];
  const { visible: jobs, hidden: hiddenJobs } = drawerJobs(allJobs);
  const running = allJobs.filter((j: JobRow) => j.status === "running");
  const active = running[0];

  const refresh = () => {
    void q.refetch();
    void qc.invalidateQueries({ queryKey: ["tracks"] });
  };

  const act = async (kind: "pause" | "resume" | "cancel", id: number) => {
    try {
      if (kind === "pause") await jobsApi.pause(id);
      else if (kind === "resume") await jobsApi.resume(id);
      else await jobsApi.cancel(id);
      refresh();
    } catch {
      /* 抽屉是辅助信息，失败不打断操作 */
    }
  };

  const pct = (j: JobRow) =>
    j.total && j.total > 0 ? Math.min(100, Math.round((j.progress / j.total) * 100)) : null;

  return (
    <div className={`job-drawer${open ? " open" : ""}`}>
      <button className="job-pill" onClick={() => setOpen((v) => !v)}>
        <span className={`dot${active ? " on" : ""}`} />
        {active ? (
          <>
            {t("任务")} {active.kind}
            {active?.phase === "walk"
              ? ` ${t("遍历中")} ${active.progress}`
              : active?.phase === "ingest"
                ? ` ${t("入库")} ${active.progress}/${active.total}`
                : pct(active) !== null && ` ${active.progress}/${active.total}`}
          </>
        ) : (
          <>{t("任务")} · {t("空闲")}</>
        )}
      </button>

      {open && (
        <div className="job-panel">
          <div className="job-panel-head">
            <b>{t("最近任务")}</b>
            {stageLabel && (
              <span className="job-stage" title={t("三个后台任务共用网络与磁盘，自动轮换可让每个都推进")}>
                {stageLabel}
              </span>
            )}
            <span className="spacer" />
            <button className="btn btn-ghost" style={{ height: 22, fontSize: "var(--f-xs)" }} onClick={refresh}>
              {t("刷新")}
            </button>
          </div>
          <div className="job-scope">
            <span className="job-scope-label">{t("处理范围")}</span>
            <input
              className="job-scope-input"
              placeholder={t("留空 = 全库；或填目录前缀")}
              value={scopeDraft ?? ""}
              onChange={(e) => setScopeDraft(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  // 输入法确认候选字时也发 Enter：组合中不能提交半截目录前缀。
                  if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
                  void saveScope(scopeDraft ?? "");
                }
              }}
            />
            <button className="job-scope-btn" onClick={() => void saveScope(scopeDraft ?? "")}>
              {t("保存")}
            </button>
            {!!scopeQ.data?.prefix && (
              <button
                className="job-scope-btn"
                onClick={() => {
                  setScopeDraft("");
                  void saveScope("");
                }}
              >
                {t("清除")}
              </button>
            )}
          </div>
          {jobs.length === 0 && <div className="side-note" style={{ padding: 8 }}>{t("还没有任务")}</div>}
          {jobs.map((j) => (
            <div className="job-row" key={j.id}>
              <span className={`job-status ${j.status}`}>{j.status}</span>
              <span className="job-kind">{j.kind}</span>
              <span className="job-progress">
                {pct(j) !== null ? `${j.progress}/${j.total}` : "—"}
              </span>
              <div className="job-actions">
                {j.status === "running" && (
                  <>
                    <button onClick={() => void act("pause", j.id)}>{t("暂停")}</button>
                    <button onClick={() => void act("cancel", j.id)}>{t("取消")}</button>
                  </>
                )}
                {/* 抽屉统一用「继续」(en: Resume)；「恢复」键的英文是 Revert / 回復 */}
                {canResumeJob(j) && (
                  <button data-testid="job-drawer-resume" onClick={() => void act("resume", j.id)}>
                    {t("继续")}
                  </button>
                )}
              </div>
            </div>
          ))}
          {hiddenJobs > 0 && (
            <Link className="side-note job-more" to="/jobs" data-testid="job-drawer-more">
              {t("还有 {n} 个任务", { n: hiddenJobs })} · {t("查看全部任务")} →
            </Link>
          )}
        </div>
      )}
    </div>
  );
}
