import { useEffect, useMemo, useState } from "react";
import { useSearchParams, Link } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AppShell } from "../../components/AppShell";
import { ErrorState } from "../../components/ui";
import { t, useLang, type Lang } from "../../i18n";
import { ApiError, countsApi, jobsApi, logsApi, systemApi, type JobRow } from "../../api/client";
import { useLibrary } from "../../state/library";
import {
  canResumeJob,
  fillTab,
  jobFamily,
  jobEmptyNoteKey,
  jobLeadKey,
  jobStatText,
  jobStats,
  jobTabs,
  pickFocusJob,
  shouldShowJobProgress,
  statTone,
} from "./jobResume";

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

const stalledWorkerText = (key: string, age: number | null | undefined, lang: Lang) => {
  // 未知 key 原样显示，别把信息吞掉。
  const label =
    key === "fp"
      ? t("指纹", lang)
      : key === "tags"
        ? t("标签补全", lang)
        : key === "scrape"
          ? t("刮削", lang)
          : key === "watchdog"
            ? t("看门狗线程", lang)
            : key;
  return typeof age === "number"
    ? t("{label}（{age} 秒未推进）", { label, age }, lang)
    : label;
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
  "write-file": "写入文件",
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
    const fam = jobFamily(job.kind);
    // 写文件 / 回收区清理的后端字段与其它任务不重叠（written/noop、purged/errors），
    // 走自己那套指标，别再到通用词表里碰运气（#512 第 3 条）。
    if (fam === "write" || fam === "purge") {
      return jobStats(job.kind, rep)
        .filter((s) => s.value != null)
        .map((s) => ({ label: s.label, n: s.value as number }));
    }
    const out: ResultItem[] = [];
    const push = (label: string, key: string) => {
      const n = rep?.[key];
      if (typeof n === "number" && n > 0) out.push({ label, n });
    };
    push("新增", "added");
    push("更新", "updated");
    push("未变", "unchanged");
    // 「收录」不再单列：遍历阶段入库的曲目已经算进「新增」，同一事实只在一处计数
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
  const countsQ = useQuery({
    queryKey: ["counts", current.id],
    queryFn: () => countsApi.get(current.id),
    enabled: current.id > 0,
    staleTime: 30_000,
    retry: 0,
  });
  // #1059：后台 worker 停滞时 /healthz?deep=1 会回 503 + stalled；在任务中心可见，别让用户以为任务在跑。
  const healthQ = useQuery({
    queryKey: ["health-deep"],
    queryFn: systemApi.healthDeep,
    refetchInterval: 15000,
    staleTime: 10_000,
    retry: 0,
  });
  const stalled = healthQ.data?.stalled ?? [];
  const healthFailed = healthQ.isError;
  const stalledDetail = stalled
    .map((key) => stalledWorkerText(key, healthQ.data?.workers_age_secs?.[key], lang))
    .join(", ");

  const jobs: JobRow[] = q.data?.items ?? [];
  // #495：任务列表请求失败时，页面原先照样说「还没有任务 / 0 个任务」——
  // 用户读到的结论是「我什么都没跑过」，而真因是这次请求没成功。
  const jobsFailed = q.isError;
  const jobsErrorStatus = q.error instanceof ApiError ? q.error.status : null;
  // 顶部结果区跟随「当前最该看的任务」：优先进行中的，否则最近一条**有结果的**
  // （#498 验收 1：以前取最新一条，新建的空任务会把首屏指标压成全 0）。
  const focus = useMemo(() => pickFocusJob(jobs), [jobs]);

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

  // 顶部结果区、右栏明细必须讲**同一个任务**：用户点哪条，头、指标、明细都跟着它。
  // 以前头跟 focus（全局最近任务）、明细跟选中项，两处数字自然对不上（#481 现象 2）。
  const shown = sel ?? focus;
  const shownRep = useMemo(() => payloadReport(shown), [shown]);
  const stats = useMemo(() => jobStats(shown?.kind ?? "", shownRep), [shown, shownRep]);
  // 结果区的进度条只画真实进度：total 为 0 时没有可画的整体，不画（不留假 0%）。
  const shownPct = shown && shown.total > 0 ? Math.min(Math.round((shown.progress / shown.total) * 100), 100) : 0;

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

  // 默认选中「当前最该看的任务」（深链优先）：选中项就是头与指标描述的那一条
  useEffect(() => {
    if (selId === null && focus) setSelId(focus.id);
  }, [focus, selId]);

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
    // 失败的任务先给「读不出的曲目」页签：那里才是失败原因（#1006 的
    // 「库根不可达」就写在这），默认停在「结果统计」只会看到一句
    // 「这个任务没有结果统计」，等于把原因藏起来。
    const j = jobs.find((x) => x.id === id);
    setTab(j && (j.status === "failed" || j.error) ? "miss" : "found");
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

  // ---- 顶部四个统计：口径跟任务类型走（见 jobResume.ts 的 jobStats），不再拿曲库全局数冒充单任务结果 ----
  const c = countsQ.data;

  const lead = shown
    ? t(
        jobLeadKey(shown.kind),
        // 只有刮削那套模板带 {n}；其余模板没有占位符，多给一个变量也无副作用
        { n: (shown.total || c?.missing || 0).toLocaleString("zh-CN") },
        lang,
      )
    : jobsFailed
      ? t("任务列表没取到：这不是「没有任务」，是这次请求失败了。")
      : t("还没有任务。在曲库点一次「扫描」，任务就会出现在这里。");

  // ---- 明细 tabs 的数量：payload 里能算的算，算不出显示「无结果」 ----
  const rep = useMemo(() => payloadReport(sel), [sel]);
  const tabs = useMemo(() => jobTabs(sel?.kind ?? "", rep), [sel?.kind, rep]);
  const selMissN = numOr(rep?.["failed"]);
  const canRetry = jobFamily(sel?.kind ?? "") === "scrape";
  const cells = useMemo(() => (sel ? resultItems(sel) : []), [sel]);

  return (
    <AppShell
      mainClassName="uj-jobs"
      statusLeft={
        <>
          <span>
            <span className="num" data-testid="jobs-total">{jobsFailed ? "—" : jobs.length.toLocaleString("zh-CN")}</span> {t("个任务")}
          </span>
          <span>
            {t("进行中")}{" "}
            <span className="num" data-testid="jobs-running">{jobsFailed ? "—" : counts.running}</span> · {t("已完成")}{" "}
            <span className="num" data-testid="jobs-done">{jobsFailed ? "—" : counts.done}</span>
            {counts.failed > 0 ? (
              <>
                {" · "}
                {t("失败")}{" "}
                <span className="num" data-testid="jobs-failed">{jobsFailed ? "—" : counts.failed}</span>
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
            {canRetry && (
              <button
                className="btn"
                data-testid="mbar-job-retry"
                disabled={busy || selMissN == null || selMissN === 0}
                onClick={() => void retryFailed()}
              >
                {t("重试", lang)}
              </button>
            )}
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
        {healthFailed ? (
          <div className="err-banner" role="status" data-testid="jobs-health-failed">
            <span>
              <b>{t("后台心跳检查暂时失败", lang)}</b>{" "}
              {t("无法确认后台任务是否停滞，稍后会自动重试。", lang)}
            </span>
          </div>
        ) : stalled.length > 0 && (
          <div className="err-banner" role="status" data-testid="jobs-stall-banner">
            <span>
              <b>{t("后台任务可能停滞", lang)}</b>{" "}
              {t("停滞的 worker：{list}。任务中心每 15 秒检查一次后台心跳，可查看日志或重启服务。", { list: stalledDetail }, lang)}
            </span>
          </div>
        )}
        {/* 结果摘要：用人话，不用 32/32 100% */}
        <div className="jobs-result">
          <h1>
            <span className="truncate">{shown ? t(kindLabel(shown.kind), lang) : t("任务")}</span>
            {shown && (
              <span data-testid="job-focus-status" className={`pill ${dotClass(shown) === "fail" ? "pill-warn" : dotClass(shown) === "done" ? "pill-ok" : "pill-pending"}`}>
                {t(statusLabel(shown.status), lang)}
              </span>
            )}
          </h1>
          <div className="jobs-lead">{lead}</div>
          {shown && shouldShowJobProgress(shown) && shown.total > 0 && (
            <div className="uj-progress-row">
              <div
                className="uj-progress"
                role="progressbar"
                aria-label={t("任务进度", lang)}
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={shownPct}
              >
                <i style={{ width: `${shownPct}%` }} />
              </div>
              <span className="uj-progress-text num">
                {shown.progress.toLocaleString("zh-CN")} / {shown.total.toLocaleString("zh-CN")}
              </span>
            </div>
          )}
          <div className="jobs-stats">
            {stats.map((s) => (
              <div
                className={`jobs-stat ${statTone(s.key)}${s.value == null ? " uj-empty" : ""}`}
                key={s.key}
              >
                <div className="l">{t(s.label, lang)}</div>
                <div className="n num" data-testid={`job-stat-${s.key}`}>
                  {/* 取不到数时 jobStatText 返回 i18n key，交给 t() 走当前语言 */}
                  {t(jobStatText(s.value), lang)}
                </div>
              </div>
            ))}
          </div>
        </div>

        <div className="jobs-cols">
          {/* 左：任务列表 */}
          <div className="jobs-list">
            {jobsFailed && (
              <ErrorState
                testId="jobs-error"
                title={
                  jobsErrorStatus !== null
                    ? t("任务列表加载失败（HTTP {status}）").replace("{status}", String(jobsErrorStatus))
                    : t("任务列表加载失败：后端不可达")
                }
                desc={t("这不是「没有任务」——这次请求没拿到数据。点「重试」再试一次；持续失败请检查服务是否在运行，或查看日志。")}
                retryLabel={t("重试")}
                onRetry={() => void q.refetch()}
                action={<Link className="link" to="/logs">{t("查看日志 →")}</Link>}
              />
            )}
            {!jobsFailed && jobs.length === 0 && (
              <div className="shell-empty" data-testid="jobs-empty">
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
                                  ? { background: "var(--color-primary)" }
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
                      {fillTab(t(tabs.found.label, lang), tabs.found.n, t(tabs.found.empty, lang))}
                    </button>
                    <button className={`vtab${tab === "miss" ? " on" : ""}`} onClick={() => setTab("miss")}>
                      {fillTab(t(tabs.miss.label, lang), tabs.miss.n, t(tabs.miss.empty, lang))}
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
                    {/* #512 第 2 条：total=0 说明任务行上没记总数（不是「0 首」），
                        这时只说「这一批」，不拿破折号冒充数字、也不谎报 0。 */}
                    {t("这一批")}
                    {sel.total > 0 && <> <b>{sel.total.toLocaleString("zh-CN")}</b> {t("首")}</>}：
                  </span>
                  <Link className="btn btn-primary" to="/review" style={{ textDecoration: "none" }}>
                    {t("全部送去复核", lang)}
                  </Link>
                  {canRetry && (
                    <button
                      data-testid="job-retry"
                      className="btn"
                      onClick={() => void retryFailed()}
                      disabled={busy || selMissN == null || selMissN === 0}
                    >
                      {t("只重试失败的 {n} 首", { n: t(jobStatText(selMissN), lang) }, lang)}
                    </button>
                  )}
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
                        {/* 写文件 / 清理不是「只写数据库」：前者改音频文件，后者真删文件 */}
                        <div className="d">{t(jobEmptyNoteKey(sel?.kind ?? ""))}</div>
                      </div>
                    </div>
                  )
                )}

                {tab === "miss" && (
                  sel.error ? (
                    <div style={{ padding: "var(--s4)" }}>
                      <div className="warnbar dangerbar" style={{ borderRadius: "var(--radius-md)" }}>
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
