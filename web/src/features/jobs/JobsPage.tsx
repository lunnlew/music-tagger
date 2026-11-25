import { useEffect, useMemo, useState } from "react";
import { useSearchParams, Link } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Appbar } from "../../components/Appbar";
import { SmartBack } from "../../components/SmartBack";
import { t, useLang, type Lang } from "../../i18n";
import { Statusbar } from "../../components/Statusbar";
import { fingerprintApi, ApiError, jobsApi, scrapeApi, tagsApi, type JobRow } from "../../api/client";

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

/** 状态点/进度的语义色：进行中=蓝，完成=绿，失败=红，暂停=黄。 */
function stateClass(j: JobRow) {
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

/** 任务中心：概览 → 分组列表 → 任务详情 → 后台任务。数据全部来自后端。 */
export function JobsPage() {
  const lang = useLang();
  const qc = useQueryClient();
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
  const fp = useQuery({
    queryKey: ["fingerprint-state"],
    queryFn: fingerprintApi.state,
    refetchInterval: 10000,
    retry: 0,
  });
  // 刮削进度：概览原来只有「待补标签」「指纹」两个胶囊，
  // 刮削跑不跑、跑到哪了完全看不见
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

  const jobs: JobRow[] = q.data?.items ?? [];
  const scrapeTotal = sr.data?.total ?? 0;
  const scrapeDone = sr.data?.processed ?? 0;
  // 深链：通知中心点「任务失败」→ /jobs?job=12 直接定位到那一条
  const [params, setParams] = useSearchParams();
  const deepJob = Number(params.get("job")) || null;
  const [selId, setSelId] = useState<number | null>(deepJob);
  const [filter, setFilter] = useState<"all" | "running" | "done" | "failed">("all");
  const [msg, setMsg] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const counts = useMemo(
    () => ({
      running: jobs.filter(isActive).length,
      done: jobs.filter((j) => j.status === "done").length,
      failed: jobs.filter((j) => j.status === "failed" || !!j.error).length,
    }),
    [jobs],
  );

  const filtered = jobs.filter((j) =>
    filter === "all"
      ? true
      : filter === "running"
        ? isActive(j)
        : filter === "failed"
          ? j.status === "failed" || !!j.error
          : j.status === "done",
  );
  const sel = filtered.find((j) => j.id === selId) ?? filtered[0];

  useEffect(() => {
    if (selId === null && filtered.length > 0) setSelId(filtered[0].id);
  }, [filtered, selId]);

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
      const act = kind === "pause" ? t("暂停") : kind === "resume" ? t("恢复") : t("取消");
      setMsg(t("已{act}任务 #{id}", { act, id: sel.id }, lang));
      void qc.invalidateQueries({ queryKey: ["jobs"] });
    } catch (e) {
      setMsg(
        e instanceof ApiError
          ? `${t("操作失败")}：HTTP ${e.status}`
          : `${t("操作失败")}：${t("后端不可达")}`,
      );
    } finally {
      setBusy(false);
    }
  };

  // 分组：进行中排最前，其余按时间
  const groups = useMemo(() => {
    const act = filtered.filter(isActive);
    const rest = filtered.filter((j) => !isActive(j));
    const out: { key: string; label: string; items: JobRow[] }[] = [];
    if (act.length) out.push({ key: "act", label: t("进行中", lang), items: act });
    if (rest.length) {
      const label =
        filter === "done" ? t("已完成", lang) : filter === "failed" ? t("失败", lang) : t("最近任务", lang);
      out.push({ key: "rest", label, items: rest });
    }
    return out;
  }, [filtered, lang, filter]);

  const indeterminate = !!sel && sel.total === 0 && isActive(sel);
  const pct = sel && sel.total > 0 ? Math.min(Math.round((sel.progress / sel.total) * 100), 100) : 0;
  const results = sel ? resultItems(sel) : [];
  // 同类型的其他任务（不含自己），最多 5 条：任务中心里最常问的是"上次跑成什么样"
  const sameKind = sel
    ? jobs.filter((j) => j.kind === sel.kind && j.id !== sel.id).slice(0, 5)
    : [];
  const tagPct = tb.data && tb.data.total > 0 ? Math.round((tb.data.done / tb.data.total) * 100) : 0;
  const fpTotal = (fp.data?.done ?? 0) + (fp.data?.pending ?? 0);
  const fpPct = fpTotal > 0 ? Math.round(((fp.data?.done ?? 0) / fpTotal) * 100) : 0;

  return (
    <>
      <Appbar>
        <SmartBack />
        <div style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>
          {t("任务中心", lang)}
        </div>
        <div className="spacer" />
        <button
          className="btn btn-ghost hide-mobile"
          onClick={() => void q.refetch()}
          disabled={q.isFetching}
        >
          {q.isFetching ? t("刷新中…", lang) : t("刷新", lang)}
        </button>
      </Appbar>

      {/* 概览胶囊本身就是筛选器：避免「一行数字 + 一行同名 chip」重复 */}
      <div className="jobs-overview">
        {(
          [
            ["all", t("全部", lang), jobs.length, ""],
            ["running", t("进行中", lang), counts.running, counts.running > 0 ? "run" : ""],
            ["done", t("已完成", lang), counts.done, "ok"],
            ["failed", t("失败", lang), counts.failed, counts.failed > 0 ? "fail" : ""],
          ] as const
        ).map(([k, label, n, tone]) => (
          <button
            key={k}
            className={`jobs-ov${tone ? " " + tone : ""}${filter === k ? " active" : ""}`}
            onClick={() => setFilter(k)}
            aria-pressed={filter === k}
          >
            <b>{n}</b>
            <span>{label}</span>
          </button>
        ))}
        <div className="spacer" />
        <div className="jobs-ov static">
          <b>{tb.data?.pending ?? "—"}</b>
          <span>{t("待补标签", lang)}</span>
        </div>
        <div className="jobs-ov static">
          <b>{fpTotal > 0 ? `${fp.data?.done} / ${fpTotal}` : "—"}</b>
          <span>{t("指纹", lang)}</span>
        </div>
        <div className="jobs-ov static">
          <b>{scrapeTotal > 0 ? `${scrapeDone} / ${scrapeTotal}` : "—"}</b>
          <span>{t("刮削", lang)}</span>
        </div>
      </div>

      <div className="shell shell-jobs">
        <aside className="panel">
          <div className="queue">
            {filtered.length === 0 && (
              <div className="jobs-empty">
                <div className="tt">{t("还没有任务", lang)}</div>
                <div className="tm">{t("在曲库点一次「扫描」就会记录任务", lang)}</div>
              </div>
            )}
            {groups.map((g) => (
              <div key={g.key}>
                <div className="job-group">
                  {g.label} · {g.items.length}
                </div>
                {g.items.map((j) => {
                  const cls = stateClass(j);
                  const p = j.total > 0 ? Math.min(Math.round((j.progress / j.total) * 100), 100) : 0;
                  return (
                    <button
                      className={`task-row${j.id === sel?.id ? " active" : ""}`}
                      key={j.id}
                      data-job={j.id}
                      onClick={() => select(j.id)}
                    >
                      <div className="row-top">
                        <span className={`dot ${cls}`} />
                        <span className="row-kind">{t(kindLabel(j.kind), lang)}</span>
                        <span className="row-time">{fmtAgo(j.created_at, lang)}</span>
                      </div>
                      <div className="row-meta">
                        <span>{t(statusLabel(j.status), lang)}</span>
                        {j.total > 0 && (
                          <span className="num">
                            {j.progress}/{j.total}
                          </span>
                        )}
                        {j.error && <span className="err">{t("有错误", lang)}</span>}
                      </div>
                      <div className={`mini-track ${cls === "done" ? "done" : cls === "fail" ? "fail" : ""}`}>
                        <i style={{ width: `${j.total > 0 ? p : isActive(j) ? 30 : 100}%` }} />
                      </div>
                    </button>
                  );
                })}
              </div>
            ))}
          </div>
        </aside>

        <main className="panel panel-solid jobs-detail">
          {!sel ? (
            <div className="jobs-empty">
              <div className="tt">{t("没有选中的任务", lang)}</div>
              <div className="tm">{t("左侧选一个任务看详情", lang)}</div>
            </div>
          ) : (
            <>
              <header className="detail-head">
                <div className="detail-title">
                  <span className={`dot ${stateClass(sel)}`} />
                  <h1>{t(kindLabel(sel.kind), lang)}</h1>
                  <span className={`pill ${stateClass(sel)}`}>{t(t(statusLabel(sel.status), lang), lang)}</span>
                  <span className="id">#{sel.id}</span>
                </div>
                <div className="detail-sub">
                  {t("创建")} {fmtTime(sel.created_at)}
                  {sel.heartbeat_at ? ` · ${t("最后活动")} ${fmtTime(sel.heartbeat_at)}` : ""}
                  {msg ? ` · ${msg}` : ""}
                </div>
              </header>

              <div className="detail-progress">
                <div className="pp-num">
                  <b>{sel.progress}</b>
                  <span>/ {sel.total > 0 ? sel.total : t("待统计")}</span>
                  {sel.total > 0 && <em>{pct}%</em>}
                </div>
                <div
                  className={`big-track${indeterminate ? " indeterminate" : ""}${
                    stateClass(sel) === "fail"
                      ? " fail"
                      : stateClass(sel) === "done"
                        ? " done"
                        : ""
                  }`}
                >
                  <i style={indeterminate ? undefined : { width: `${pct}%` }} />
                </div>
                {(() => {
                  const line = indeterminate
                    ? sel.message || t("进行中…", lang)
                    : sel.status === "paused"
                      ? t("已暂停，进度保持不动", lang)
                      : sel.message || "";
                  return line ? <div className="detail-msg">{line}</div> : null;
                })()}
              </div>

              <div className="detail-grid">
                <section className="detail-main">
                  {results.length > 0 && (
                    <div className="result-grid">
                      {results.map((r) => (
                        <div className="result-cell" key={r.label}>
                          <b>{r.n}</b>
                          <span>{r.label}</span>
                        </div>
                      ))}
                    </div>
                  )}
                  {sel.error && (
                    <div className="detail-error">
                      <b>{t("错误", lang)}</b>
                      <span>{sel.error}</span>
                    </div>
                  )}
                  {results.length === 0 && !sel.error && (
                    <div className="detail-hint">
                      {isActive(sel)
                        ? t("任务正在跑，结束后这里会显示结果统计。", lang)
                        : t("这个任务没有结果统计。", lang)}
                    </div>
                  )}

                  {sameKind.length > 0 && (
                    <div className="same-kind">
                      <div className="same-kind-head">
                        {t("同类任务最近 {n} 次", { n: sameKind.length }, lang)}
                      </div>
                      {sameKind.map((j) => (
                        <button
                          key={j.id}
                          className="same-kind-row"
                          onClick={() => select(j.id)}
                        >
                          <span className={`dot ${stateClass(j)}`} />
                          <span className="sk-time">{fmtTime(j.created_at)}</span>
                          <span className="sk-state">{t(statusLabel(j.status), lang)}</span>
                          <span className="sk-num">
                            {j.progress}/{j.total > 0 ? j.total : "—"}
                          </span>
                        </button>
                      ))}
                    </div>
                  )}
                </section>

                <aside className="detail-side">
                  <div className="detail-side-head">{t("任务信息", lang)}</div>
                  <div className="detail-kv">
                    <span>{t("类型", lang)}</span>
                    <b>{t(kindLabel(sel.kind), lang)}</b>
                  </div>
                  <div className="detail-kv">
                    <span>{t("状态", lang)}</span>
                    <b>{t(statusLabel(sel.status), lang)}</b>
                  </div>
                  <div className="detail-kv">
                    <span>{t("进度", lang)}</span>
                    <b>
                      {sel.progress} / {sel.total > 0 ? sel.total : t("待统计", lang)}
                    </b>
                  </div>
                  <div className="detail-kv">
                    <span>{t("创建时间", lang)}</span>
                    <b>{fmtTime(sel.created_at)}</b>
                  </div>
                  <div className="detail-actions">
                    {isActive(sel) && (
                      <button className="btn btn-ghost" onClick={() => void ctl("pause")} disabled={busy}>
                        {t("暂停", lang)}
                      </button>
                    )}
                    {sel.status === "paused" && (
                      <button className="btn btn-ghost" onClick={() => void ctl("resume")} disabled={busy}>
                        {t("恢复", lang)}
                      </button>
                    )}
                    {isActive(sel) && (
                      <button className="btn btn-subtle" onClick={() => void ctl("cancel")} disabled={busy}>
                        {t("取消任务", lang)}
                      </button>
                    )}
                  </div>
                </aside>
              </div>
            </>
          )}
        </main>

        <aside className="panel jobs-bg">
          <div className="bg-card">
            <div className="bg-head">
              <span>{t("标签补全", lang)}</span>
              <b>
                {tb.data ? `${tb.data.done} / ${tb.data.total}` : "—"}
              </b>
            </div>
            <div className="mini-track done">
              <i style={{ width: `${tagPct}%` }} />
            </div>
            <div className="bg-note">
              {t("扫描只建索引，标签由后台线程补；新入库的自动排队。", lang)}
            </div>
          </div>

          <div className="bg-card">
            <div className="bg-head">
              <span>{t("音频指纹", lang)}</span>
              <b>{fpTotal > 0 ? `${fp.data?.done} / ${fpTotal}` : "—"}</b>
            </div>
            <div className="mini-track">
              <i style={{ width: `${fpPct}%` }} />
            </div>
            <div className="bg-note">
              {t("内嵌 AcoustID {a} · 内容指纹 {c} · 读不到 {m}", {
                a: fp.data?.acoustid ?? 0,
                c: fp.data?.content ?? 0,
                m: fp.data?.missing ?? 0,
              }, lang)}
            </div>
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <>
            <span>
              {counts.running} {t("个任务进行中")}
            </span>
            <span className="sep" />
            <span>{t("任务总数 {n}", { n: jobs.length })}</span>
          </>
        }
        right={
          <Link className="link" to="/review">
            {t("复核队列 →")}
          </Link>
        }
      />
    </>
  );
}
