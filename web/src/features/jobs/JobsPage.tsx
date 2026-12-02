import { useEffect, useMemo, useState } from "react";
import { useSearchParams, Link } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AppShell } from "../../components/AppShell";
import { t, useLang, type Lang } from "../../i18n";
import {
  countsApi,
  jobsApi,
  logsApi,
  scrapeApi,
  tagsApi,
  type JobRow,
} from "../../api/client";
import { useLibrary } from "../../state/library";
import { canResumeJob, shouldShowJobProgress } from "./jobResume";

const fmtTime = (sec: number) => {
  const d = new Date(sec * 1000);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
};

/** 「5 分钟前」这类相对时间：列表里比绝对时间好扫。 */
const fmtAgo = (sec: number, lang: Lang) => {
  const diff = Math.max(0, Math.floor(Date.now() / 1000) - sec);
  if (diff < 60) return t("刚刚", lang);
  if (diff < 3600) return t("{n} 分钟前", { n: Math.floor(diff / 60) }, lang);
  if (diff < 86400) return t("{n} 小时前", { n: Math.floor(diff / 3600) }, lang);
  return fmtTime(sec);
};

/** 任务类型 → 中文名。后端 kind 是英文标识，界面上不该直接露出。 */
const KIND_LABEL: Record<string, string> = {
  scan: "扫描曲库",
  "scrape-batch": "批量刮削",
  "scrape-apply": "批量应用标签",
  "scrape-recheck": "复核建议",
  "cover-fill": "补封面",
  "import-apply": "导入",
  "trash-purge": "清理回收站",
  "organize-apply": "整理归档",
  "organize-reverse": "撤销整理",
  fingerprint: "指纹计算",
  scrape: "刮削",
};

const kindLabel = (kind: string) => KIND_LABEL[kind] ?? kind;

const STATUS_LABEL: Record<string, string> = {
  running: "进行中",
  queued: "排队中",
  done: "已完成",
  failed: "失败",
  cancelled: "已取消",
  paused: "已暂停",
};

const statusLabel = (s: string) => STATUS_LABEL[s] ?? s;

const isActive = (j: JobRow) => j.status === "running" || j.status === "queued";

/** 状态点：进行中=蓝，完成=绿，失败=红，暂停=黄。 */
function dotClass(j: JobRow) {
  if (j.status === "failed" || j.error) return "fail";
  if (j.status === "done") return "done";
  if (j.status === "paused") return "paused";
  if (j.status === "cancelled") return "cancelled";
  return "running";
}

/** 结果里的数字：把 payload 里人看得懂的计数挑出来，别整段 JSON 糊在界面上。 */
type ResultItem = { label: string; n: number };
function resultItems(job: JobRow): ResultItem[] {
  if (!job.payload) return [];
  try {
    const v = JSON.parse(job.payload);
    const rep = v?.report ?? v?.reports?.[0]?.report ?? v;
    const out: ResultItem[] = [];
    const push = (label: string, key: string) => {
      const n = rep?.[key];
      if (typeof n === "number" && n > 0) out.push({ label, n });
    };
    push("新增", "added");
    push("更新", "updated");
    push("未变", "unchanged");
    push("收录", "indexed");
    push("音频", "audio");
    push("已补", "applied");
    push("写入音频", "embedded");
    push("已清理", "purged");
    push("待补标签", "tags_deferred");
    push("重复目录", "case_aliases");
    // 「失败 0」本身是信息：用户会专门找这一项
    const zeroOk: [string, string][] = [
      ["失败", "failed"],
      ["跳过", "skipped"],
      ["读不出", "read_failed"],
    ];
    for (const [label, key] of zeroOk) {
      if (typeof rep?.[key] === "number") out.push({ label, n: rep[key] });
    }
    return out;
  } catch {
    return [];
  }
}

/** payload 里的原始 report 对象（找「已找到/没找到」用） */
function payloadReport(job: JobRow | null | undefined): Record<string, unknown> | null {
  if (!job?.payload) return null;
  try {
    const v = JSON.parse(job.payload);
    return (v?.report ?? v?.reports?.[0]?.report ?? v) as Record<string, unknown>;
  } catch {
    return null;
  }
}

const numOr = (v: unknown): number | null => (typeof v === "number" ? v : null);

/**
 * 任务中心（对照 design/redesign/jobs.html）。
 *
 * 重设计要点（SPEC R4）：
 * - 顶部结果区用人话：找到匹配 / 没找到 / 还在队列里 / 预计还要多久，
 *   不再出现「32/32 100%」这种没人看得懂的展示。
 * - 左：任务列表（进行中/已完成/失败 分组）；右：选中任务的明细 tabs。
 * - 数据来自现有 jobsApi / countsApi / scrapeApi / tagsApi；算不出的显示「—」。
 */
export function JobsPage() {
  const lang = useLang();
  const qc = useQueryClient();
  const { current } = useLibrary();
  const q = useQuery({
    queryKey: ["jobs"],
    queryFn: jobsApi.list,
    retry: 1,
    // 有任务在跑就每 2 秒刷新：后台任务的进度必须能看见
    refetchInterval: (query) => {
      const items = (query.state.data as { items?: JobRow[] } | undefined)?.items ?? [];
      return items.some(isActive) ? 2000 : false;
    },
  });
  // 刮削进度与队列：顶部四个统计的「还在队列里 / 预计还要」来自这里
  const sr = useQuery({
    queryKey: ["scrape-state"],
    queryFn: scrapeApi.state,
    refetchInterval: (query) => {
      const d = query.state.data as { processed?: number; total?: number } | undefined;
      return (d?.processed ?? 0) < (d?.total ?? 0) ? 5000 : 30000;
    },
    retry: 0,
  });
  const tb = useQuery({
    queryKey: ["tags-backfill"],
    queryFn: tagsApi.state,
    refetchInterval: (query) => {
      const d = query.state.data as { pending?: number } | undefined;
      return (d?.pending ?? 0) > 0 ? 3000 : 15000;
    },
    retry: 0,
  });
  const countsQ = useQuery({
    queryKey: ["counts", current.id],
    queryFn: () => countsApi.get(current.id),
    enabled: current.id > 0,
    staleTime: 30_000,
    retry: 0,
  });

  const jobs: JobRow[] = q.data?.items ?? [];
  // 顶部结果区跟随「当前最该看的任务」：优先进行中的，否则最近一条
  const focus = useMemo(() => jobs.find(isActive) ?? jobs[0] ?? null, [jobs]);

  // 深链：通知中心点「任务失败」→ /jobs?job=12 直接定位到那一条
  const [params, setParams] = useSearchParams();
  const deepJob = Number(params.get("job")) || null;
  const [selId, setSelId] = useState<number | null>(deepJob);
  const [tab, setTab] = useState<"found" | "miss" | "log">("found");
  const [msg, setMsg] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const sel = useMemo(() => jobs.find((j) => j.id === selId) ?? null, [jobs, selId]);
  const counts = useMemo(
    () => ({
      running: jobs.filter(isActive).length,
      done: jobs.filter((j) => j.status === "done").length,
      failed: jobs.filter((j) => j.status === "failed" || !!j.error).length,
    }),
    [jobs],
  );

  // 分组：进行中（含暂停）/ 已完成（含取消）/ 失败
  const groups = useMemo(() => {
    const act = jobs.filter((j) => isActive(j) || j.status === "paused");
    const done = jobs.filter((j) => j.status === "done" || j.status === "cancelled");
    const fail = jobs.filter((j) => j.status === "failed" || !!j.error);
    const out: { key: string; label: string; items: JobRow[] }[] = [];
    if (act.length) out.push({ key: "act", label: t("进行中", lang), items: act });
    if (done.length) out.push({ key: "done", label: t("已完成", lang), items: done });
    if (fail.length) out.push({ key: "fail", label: t("失败", lang), items: fail });
    return out;
  }, [jobs, lang]);

  // 默认选中第一条（深链优先）
  useEffect(() => {
    if (selId === null && jobs.length > 0) setSelId(jobs[0].id);
  }, [jobs, selId]);

  // URL 里的 job 变了（比如从通知跳进来）就跟着选中
  useEffect(() => {
    if (deepJob !== null && deepJob !== selId) setSelId(deepJob);
  }, [deepJob, selId]);

  // 选中项滚进可见区：深链进来时列表可能停在上一条
  useEffect(() => {
    if (selId === null) return;
    const el = document.querySelector(`[data-job="${selId}"]`);
    // center：nearest 会把半截行留在底边，看起来像被状态栏切了
    el?.scrollIntoView({ block: "center" });
  }, [selId]);

  const select = (id: number) => {
    setSelId(id);
    setMsg(null);
    const next = new URLSearchParams(params);
    next.set("job", String(id));
    setParams(next, { replace: true });
  };

  const ctl = async (kind: "pause" | "resume" | "cancel") => {
    if (!sel) return;
    setBusy(true);
    try {
      if (kind === "pause") await jobsApi.pause(sel.id);
      else if (kind === "resume") await jobsApi.resume(sel.id);
      else await jobsApi.cancel(sel.id);
      const act = kind === "pause" ? t("暂停") : kind === "resume" ? t("继续") : t("取消");
      setMsg(t("已{act}任务 #{id}", { act, id: sel.id }, lang));
      void qc.invalidateQueries({ queryKey: ["jobs"] });
    } catch {
      setMsg(`${t("操作失败")}：${t("后端不可达")}`);
    } finally {
      setBusy(false);
    }
  };

  // 只重试失败的：把写入失败的建议放回待确认队列（现有接口）
  const retryFailed = async () => {
    setBusy(true);
    try {
      const r = await countsApi.retryFailed();
      setMsg(t("已放回 {n} 条失败的建议，可到复核页处理", { n: r.requeued }, lang));
    } catch {
      setMsg(`${t("操作失败")}：${t("后端不可达")}`);
    } finally {
      setBusy(false);
    }
  };

  // 原始日志 tab：tail 服务端日志（选中任务的相关行混在里面）
  const logsQ = useQuery({
    queryKey: ["logs-tail", "jobs"],
    queryFn: () => logsApi.tail(200),
    enabled: tab === "log",
    retry: 0,
  });

  // ---- 顶部四个统计（人话，不是百分比） ----
  const c = countsQ.data;
  const foundN = c?.suggested ?? null; // 找到匹配 = 待复核建议数
  const missN = c?.no_match ?? null; // 没找到
  const queuedN = sr.data ? sr.data.pending : (tb.data?.pending ?? null); // 还在队列里
  const etaN = sr.data?.eta_minutes ?? null; // TODO(backend)：扫描类任务没有 ETA，先显示 —
  const fmt = (n: number | null) => (n == null ? "—" : n.toLocaleString("zh-CN"));

  const lead = focus
    ? focus.kind === "scan"
      ? t("这一批扫描音乐文件夹入库。只读取文件，不会改动你的音频文件。")
      : focus.kind.startsWith("scrape") || focus.kind === "fingerprint"
        ? t(
            "这一批给 {n} 首曲目找标签。结果只写进数据库，不会改动你的音频文件。",
            { n: (focus.total || c?.missing || 0).toLocaleString("zh-CN") },
            lang,
          )
        : t("结果只写进数据库，不会改动你的音频文件。")
    : t("还没有任务。在曲库点一次「扫描」，任务就会出现在这里。");

  // ---- 明细 tabs 的数量：payload 里能算的算，算不出显示 — ----
  const rep = useMemo(() => payloadReport(sel), [sel]);
  const selFoundN = numOr(rep?.["applied"]) ?? numOr(rep?.["updated"]) ?? numOr(rep?.["added"]);
  const selMissN = numOr(rep?.["failed"]);
  const cells = useMemo(() => (sel ? resultItems(sel) : []), [sel]);

  return (
    <AppShell
      statusLeft={
        <>
          <span>
            <span className="num">{jobs.length.toLocaleString("zh-CN")}</span> {t("个任务")}
          </span>
          <span>
            {t("进行中")} <span className="num">{counts.running}</span> · {t("已完成")}{" "}
            <span className="num">{counts.done}</span>
            {counts.failed > 0 ? (
              <>
                {" · "}
                {t("失败")} <span className="num">{counts.failed}</span>
              </>
            ) : null}
          </span>
          {msg ? <span className="truncate" data-testid="job-message">{msg}</span> : null}
        </>
      }
      statusRight={
        <Link to="/library" style={{ textDecoration: "none" }}>
          {t("回到曲库 →")}
        </Link>
      }
      mobileBarLabel={t("任务操作")}
      mobileBar={
        sel ? (
          <>
            {(isActive(sel) || canResumeJob(sel)) && (
              <button
                className="btn"
                data-testid="mbar-job-pause-resume"
                disabled={busy}
                onClick={() => void ctl(canResumeJob(sel) ? "resume" : "pause")}
              >
                {canResumeJob(sel) ? t("继续", lang) : t("暂停", lang)}
              </button>
            )}
            <button
              className="btn"
              data-testid="mbar-job-retry"
              disabled={busy || selMissN == null || selMissN === 0}
              onClick={() => void retryFailed()}
            >
              {t("重试", lang)}
            </button>
            {isActive(sel) && (
              <button
                className="btn btn-danger"
                data-testid="mbar-job-cancel"
                disabled={busy}
                onClick={() => void ctl("cancel")}
              >
                {t("取消任务", lang)}
              </button>
            )}
          </>
        ) : undefined
      }
    >
      <div className="jobs-page">
        {/* 结果摘要：用人话，不用 32/32 100% */}
        <div className="jobs-result">
          <h1>
            <span className="truncate">{focus ? t(kindLabel(focus.kind), lang) : t("任务")}</span>
            {focus && (
              <span data-testid="job-focus-status" className={`pill ${dotClass(focus) === "fail" ? "pill-warn" : dotClass(focus) === "done" ? "pill-ok" : "pill-pending"}`}>
                {t(statusLabel(focus.status), lang)}
              </span>
            )}
          </h1>
          <div className="jobs-lead">{lead}</div>
          <div className="jobs-stats">
            <div className="jobs-stat ok">
              <div className="n num">{fmt(foundN)}</div>
              <div className="l">{t("找到匹配")}</div>
            </div>
            <div className="jobs-stat fail">
              <div className="n num">{fmt(missN)}</div>
              <div className="l">{t("没找到")}</div>
            </div>
            <div className="jobs-stat wait">
              <div className="n num">{fmt(queuedN)}</div>
              <div className="l">{t("还在队列里")}</div>
            </div>
            <div className="jobs-stat">
              <div className="n num">{fmt(etaN)}</div>
              <div className="l">{t("预计还要（分钟）")}</div>
            </div>
          </div>
        </div>

        <div className="jobs-cols">
          {/* 左：任务列表 */}
          <div className="jobs-list">
            {jobs.length === 0 && (
              <div className="shell-empty">
                <div>
                  <div className="t">{t("还没有任务")}</div>
                  <div className="d">{t("在曲库点一次「扫描」就会记录任务。")}</div>
                </div>
              </div>
            )}
            {groups.map((g) => (
              <div key={g.key}>
                <div className="jgrp">
                  {g.label} · {g.items.length}
                </div>
                {g.items.map((j) => {
                  const p = j.total > 0 ? Math.min(Math.round((j.progress / j.total) * 100), 100) : 0;
                  const cls = dotClass(j);
                  return (
                    <button
                      className={`jtask${j.id === sel?.id ? " on" : ""}`}
                      key={j.id}
                      data-job={j.id}
                      data-testid="job-row"
                      onClick={() => select(j.id)}
                    >
                      <div className="nm">
                        <span
                          className={`dot${cls === "done" ? "" : cls === "fail" ? " off" : ""}`}
                          style={
                            cls === "fail"
                              ? { background: "var(--danger)" }
                              : cls === "paused"
                                ? { background: "var(--warning)" }
                                : cls === "running"
                                  ? { background: "var(--primary)" }
                                  : undefined
                          }
                        />
                        <span className="truncate">{t(kindLabel(j.kind), lang)}</span>
                      </div>
                      <div className="mt">
                        {j.total > 0
                          ? `${t("已处理")} ${j.progress.toLocaleString("zh-CN")} / ${j.total.toLocaleString("zh-CN")} · ${fmtAgo(j.created_at, lang)}`
                          : `${t(statusLabel(j.status), lang)} · ${fmtAgo(j.created_at, lang)}`}
                      </div>
                      {shouldShowJobProgress(j) && (
                        <div className="prog">
                          {/* 宽度必须始终是明确值：total===0 时 p 已是 0，不再依赖
                              .prog i 的 CSS 默认 32%（shell.css:203）兜底，避免画出假进度条。 */}
                          <i style={{ width: `${p}%` }} />
                        </div>
                      )}
                    </button>
                  );
                })}
              </div>
            ))}
          </div>

          {/* 右：选中任务的明细 */}
          <div className="jobs-detail" data-testid="job-detail">
            {!sel ? (
              <div className="shell-empty">
                <div>
                  <div className="t">{t("没有选中的任务")}</div>
                  <div className="d">{t("左侧选一个任务，看它扫到了多少、哪些没找到。")}</div>
                </div>
              </div>
            ) : (
              <>
                <div className="viewtabs">
                  <div className="tabs">
                    <button className={`vtab${tab === "found" ? " on" : ""}`} onClick={() => setTab("found")}>
                      {t("已找到的 {n} 首", { n: selFoundN == null ? "—" : selFoundN.toLocaleString("zh-CN") }, lang)}
                    </button>
                    <button className={`vtab${tab === "miss" ? " on" : ""}`} onClick={() => setTab("miss")}>
                      {t("没找到的 {n} 首", { n: selMissN == null ? "—" : selMissN.toLocaleString("zh-CN") }, lang)}
                    </button>
                    <button className={`vtab${tab === "log" ? " on" : ""}`} onClick={() => setTab("log")}>
                      {t("原始日志", lang)}
                    </button>
                  </div>
                  {(isActive(sel) || canResumeJob(sel)) && (
                    <button
                      data-testid="job-pause-resume"
                      className="btn"
                      onClick={() => void ctl(canResumeJob(sel) ? "resume" : "pause")}
                      disabled={busy}
                    >
                      {canResumeJob(sel) ? t("继续", lang) : t("暂停", lang)}
                    </button>
                  )}
                </div>

                <div className="ops">
                  <span className="range">
                    {t("这一批")} <b>{sel.total > 0 ? sel.total.toLocaleString("zh-CN") : "—"}</b> {t("首")}：
                  </span>
                  <Link className="btn" to="/review" style={{ textDecoration: "none" }}>
                    {t("全部送去复核", lang)}
                  </Link>
                  <button
                    data-testid="job-retry"
                    className="btn"
                    onClick={() => void retryFailed()}
                    disabled={busy || selMissN == null || selMissN === 0}
                  >
                    {t("只重试失败的 {n} 首", { n: selMissN == null ? "—" : selMissN.toLocaleString("zh-CN") }, lang)}
                  </button>
                  <span className="sel">
                    {isActive(sel) && (
                      <button className="btn btn-danger" data-testid="job-cancel" onClick={() => void ctl("cancel")} disabled={busy}>
                        {t("取消任务", lang)}
                      </button>
                    )}
                  </span>
                </div>

                {tab === "found" && (
                  cells.length > 0 ? (
                    <div className="jobs-cells">
                      {cells.map((r) => (
                        <div className="jobs-cell" key={r.label}>
                          <b>{r.n.toLocaleString("zh-CN")}</b>
                          <span>{t(r.label, lang)}</span>
                        </div>
                      ))}
                    </div>
                  ) : (
                    <div className="shell-empty">
                      <div>
                        <div className="t">
                          {isActive(sel) ? t("任务正在跑，结束后这里会显示结果统计。") : t("这个任务没有结果统计。")}
                        </div>
                        <div className="d">{t("结果只写进数据库，不会改动你的音频文件。")}</div>
                      </div>
                    </div>
                  )
                )}

                {tab === "miss" && (
                  sel.error ? (
                    <div style={{ padding: "var(--s4)" }}>
                      <div className="warnbar dangerbar" style={{ borderRadius: "var(--r-md)" }}>
                        <b>{t("任务失败的原因")}</b>
                      </div>
                      <div className="jobs-log">{sel.error}</div>
                    </div>
                  ) : (
                    <div className="shell-empty">
                      <div>
                        <div className="t">{t("没有失败的项目")}</div>
                        <div className="d">
                          {t("如果有曲目没匹配到或读不出来，原因会显示在这里，可以只重试失败的那部分。")}
                        </div>
                      </div>
                    </div>
                  )
                )}

                {tab === "log" &&
                  (logsQ.data?.lines?.length ? (
                    <pre className="jobs-log">{logsQ.data.lines.slice(-80).join("\n")}</pre>
                  ) : (
                    <div className="shell-empty">
                      <div>
                        <div className="t">{t("暂时没有日志")}</div>
                        <div className="d">{t("任务运行时写下的记录会显示在这里。")}</div>
                      </div>
                    </div>
                  ))}
              </>
            )}
          </div>
        </div>
      </div>
    </AppShell>
  );
}
