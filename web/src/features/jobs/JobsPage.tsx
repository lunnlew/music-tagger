import { useEffect, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Appbar } from "../../components/Appbar";
import { SmartBack } from "../../components/SmartBack";
import { t, useLang } from "../../i18n";
import { Statusbar } from "../../components/Statusbar";
import { fingerprintApi, ApiError, jobsApi, tagsApi, type JobRow } from "../../api/client";

const fmtTime = (sec: number) => {
  const d = new Date(sec * 1000);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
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

/** 从 payload 里挑几个关键数字显示，避免整段 JSON 糊在界面上。 */
function payloadSummary(job: JobRow): string {
  if (!job.payload) return "";
  try {
    const v = JSON.parse(job.payload);
    const rep = v?.report ?? v?.reports?.[0]?.report ?? v;
    const parts: string[] = [];
    const push = (label: string, key: string) => {
      const n = rep?.[key];
      if (typeof n === "number" && n > 0) parts.push(`${label} ${n}`);
    };
    push("新增", "added");
    push("更新", "updated");
    push("未变", "unchanged");
    push("已补", "applied");
    push("写入音频", "embedded");
    push("失败", "failed");
    push("无来源", "no_source");
    push("已清理", "purged");
    push("音频", "audio");
    if (parts.length === 0 && Array.isArray(v?.errors) && v.errors.length > 0) {
      parts.push(`错误 ${v.errors.length}`);
    }
    return parts.join(" · ");
  } catch {
    return "";
  }
}

/** 任务中心：任务列表 / 进度 / 控制全部走后端，无演示数据。 */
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
  // 指纹后台任务进度（每 10s 刷新）
  const fp = useQuery({
    queryKey: ["fingerprint-state"],
    queryFn: fingerprintApi.state,
    refetchInterval: 10000,
    retry: 0,
  });
  // 标签补全进度：扫描只建索引，标签由后台 worker 补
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
  const [selId, setSelId] = useState<number | null>(null);
  const [statusFilter, setStatusFilter] = useState<"all" | "running" | "done" | "failed">("all");
  const [msg, setMsg] = useState<string | null>(null);
  const [lastRefresh, setLastRefresh] = useState<string>("—");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (q.dataUpdatedAt) {
      const d = new Date(q.dataUpdatedAt);
      setLastRefresh(
        `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}:${String(d.getSeconds()).padStart(2, "0")}`,
      );
    }
  }, [q.dataUpdatedAt]);

  const filtered = jobs.filter((j) =>
    statusFilter === "all"
      ? true
      : statusFilter === "running"
        ? isActive(j)
        : statusFilter === "failed"
          ? j.status === "failed" || !!j.error
          : j.status === "done",
  );

  // 选中的任务：优先用用户点的那条，否则列表第一条
  const sel = filtered.find((j) => j.id === selId) ?? filtered[0];

  useEffect(() => {
    if (selId === null && filtered.length > 0) setSelId(filtered[0].id);
  }, [filtered, selId]);

  const ctl = async (kind: "pause" | "resume" | "cancel") => {
    if (!sel) return;
    setBusy(true);
    try {
      if (kind === "pause") await jobsApi.pause(sel.id);
      else if (kind === "resume") await jobsApi.resume(sel.id);
      else await jobsApi.cancel(sel.id);
      setMsg(
        t("已{act}任务 #{id}")
          .replace("{act}", kind === "pause" ? t("暂停") : kind === "resume" ? t("恢复") : t("取消"))
          .replace("{id}", String(sel.id)),
      );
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

  const running = jobs.filter(isActive).length;
  const done = jobs.filter((j) => j.status === "done").length;
  const failed = jobs.filter((j) => j.status === "failed" || !!j.error).length;
  // total=0 表示"还在数"：进度不确定，不画百分比
  const indeterminate = !!sel && sel.total === 0 && isActive(sel);
  const pct = sel && sel.total > 0 ? Math.min(Math.round((sel.progress / sel.total) * 100), 100) : 0;

  return (
    <>
      <Appbar>
        <SmartBack />
        <div style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>
          {t("任务中心", lang)}
        </div>
        <div className="spacer" />
        <button className="btn btn-ghost hide-mobile" onClick={() => void q.refetch()} disabled={q.isFetching}>
          {q.isFetching ? t("刷新中…", lang) : t("刷新", lang)}
        </button>
        <button
          className="btn btn-ghost"
          onClick={() => void ctl(sel?.status === "paused" ? "resume" : "pause")}
          disabled={busy || !sel || (!isActive(sel) && sel?.status !== "paused")}
        >
          {sel?.status === "paused" ? t("恢复", lang) : t("暂停", lang)}
        </button>
      </Appbar>

      <div className="mchips">
        <button className={`chip${statusFilter === "all" ? " active" : ""}`} onClick={() => setStatusFilter("all")}>
          {t("全部", lang)} {jobs.length}
        </button>
        <button className={`chip${statusFilter === "running" ? " active" : ""}`} onClick={() => setStatusFilter("running")}>
          {t("进行中", lang)} {running}
        </button>
        <button className={`chip${statusFilter === "done" ? " active" : ""}`} onClick={() => setStatusFilter("done")}>
          {t("已完成", lang)} {done}
        </button>
        <button className={`chip${statusFilter === "failed" ? " active" : ""}`} onClick={() => setStatusFilter("failed")}>
          {t("失败", lang)} {failed}
        </button>
      </div>

      <div className="shell shell-jobs">
        <aside className="panel">
          <div className="queue">
            {filtered.length === 0 && (
              <div className="task-item">
                <div className="tt">{t("还没有任务")}</div>
                <div className="tm">{t("在曲库点一次「扫描」就会记录任务")}</div>
              </div>
            )}
            {filtered.map((j) => {
              const p = j.total > 0 ? Math.min(Math.round((j.progress / j.total) * 100), 100) : 0;
              const cls = j.status === "failed" ? "fail" : isActive(j) ? "ok" : "";
              return (
                <a
                  className={`task-item${j.id === sel?.id ? " active" : ""}`}
                  href="/jobs"
                  key={j.id}
                  onClick={(e) => {
                    e.preventDefault();
                    setSelId(j.id);
                  }}
                >
                  <div className="tt">
                    {t(kindLabel(j.kind))} · #{j.id}
                  </div>
                  <div className="tm">
                    {fmtTime(j.created_at)} · {t(statusLabel(j.status))}
                    {j.total > 0 ? ` · ${j.progress}/${j.total}` : ""}
                  </div>
                  {j.message && isActive(j) && (
                    <div className="tm" style={{ opacity: 0.75 }}>
                      {j.message}
                    </div>
                  )}
                  <div className={`mini-track${cls ? ` ${cls}` : ""}`}>
                    <i style={{ width: `${j.total > 0 ? p : isActive(j) ? 30 : 100}%` }} />
                  </div>
                </a>
              );
            })}
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="progress-head">
            <h1>{sel ? `${t(kindLabel(sel.kind))} · #${sel.id}` : t("没有选中的任务")}</h1>
            <div className="meta">
              {msg ??
                (sel
                  ? `${fmtTime(sel.created_at)} · ${t(statusLabel(sel.status))} · ${
                      sel.total > 0 ? `${sel.progress}/${sel.total}` : t("总数待统计")
                    }${sel.message && isActive(sel) ? ` · ${sel.message}` : ""}`
                  : t("左侧选一个任务看详情"))}
            </div>
            <div
              className={`big-track${indeterminate ? " indeterminate" : ""}${
                sel?.status === "failed" ? " fail" : sel?.status === "done" ? " done" : ""
              }`}
            >
              <i style={indeterminate ? undefined : { width: `${pct}%` }} />
            </div>
          </div>

          <div className="stats">
            <div className="stat ok">
              <div className="n">{sel?.progress ?? 0}</div>
              <div className="l">{t("已处理")}</div>
            </div>
            <div className="stat warn">
              <div className="n">{sel && sel.total > 0 ? Math.max(sel.total - sel.progress, 0) : "—"}</div>
              <div className="l">{t("待处理")}</div>
            </div>
            <div className="stat fail">
              <div className="n">{sel?.error ? 1 : 0}</div>
              <div className="l">{t("失败")}</div>
            </div>
          </div>

          <div style={{ padding: "0 var(--s4) 8px", fontSize: "var(--t-xs)", color: "var(--muted)", display: "flex", gap: 8 }}>
            <span>{q.isFetching ? t("刷新中…", lang) : `${t("最近刷新")} ${lastRefresh}`}</span>
            <span style={{ marginLeft: "auto" }}>
              {indeterminate ? t("进行中…") : `${sel?.progress ?? 0} / ${sel?.total ?? 0}`}
            </span>
          </div>

          <div style={{ flex: 1, overflow: "auto" }}>
            <div className="file-row">
              <span className="p">{sel?.error ?? payloadSummary(sel ?? ({} as JobRow)) ?? ""}</span>
              <span className="r">{sel ? fmtTime(sel.created_at) : "—"}</span>
              <span className="r">
                <span className={`badge ${sel?.error || sel?.status === "failed" ? "fail" : "ok"}`}>
                  {sel ? t(statusLabel(sel.status)) : "—"}
                </span>
              </span>
            </div>
            {sel?.error && (
              <div className="file-row">
                <span className="p" style={{ color: "var(--danger, #d33)" }}>
                  {sel.error}
                </span>
                <span className="r">—</span>
                <span className="r">
                  <span className="badge fail">{t("错误")}</span>
                </span>
              </div>
            )}
          </div>
        </main>

        <aside className="panel">
          <div className="section-title" style={{ margin: "12px 12px 6px" }}>
            {t("标签补全", lang)}
          </div>
          <div style={{ padding: "0 12px 6px" }}>
            <div className="kv">
              <span>{t("已有标签", lang)}</span>
              <b>
                {tb.data ? `${tb.data.done} / ${tb.data.total}` : "—"}
              </b>
            </div>
            <div className="kv">
              <span>{t("待补", lang)}</span>
              <b>{tb.data?.pending ?? "—"}</b>
            </div>
            <div className="mini-track ok" style={{ marginTop: 6 }}>
              <i
                style={{
                  width: `${
                    tb.data && tb.data.total > 0
                      ? Math.round((tb.data.done / tb.data.total) * 100)
                      : 0
                  }%`,
                }}
              />
            </div>
            <div className="side-note" style={{ marginTop: 6 }}>
              {t("扫描只建索引，标签由后台 8 线程补；新入库的会自动排队。", lang)}
            </div>
          </div>

          <div className="section-title" style={{ margin: "12px 12px 6px" }}>
            {t("音频指纹", lang)}
          </div>
          <div style={{ padding: "0 12px 6px" }}>
            <div className="kv">
              <span>{t("已完成", lang)}</span>
              <b>{fp.data ? `${fp.data.done} / ${fp.data.done + fp.data.pending}` : "—"}</b>
            </div>
            <div className="kv">
              <span>{t("内嵌 AcoustID", lang)}</span>
              <b>{fp.data?.acoustid ?? "—"}</b>
            </div>
            <div className="kv">
              <span>{t("内容指纹", lang)}</span>
              <b>{fp.data?.content ?? "—"}</b>
            </div>
            <div className="kv">
              <span>{t("读不到文件", lang)}</span>
              <b>{fp.data?.missing ?? "—"}</b>
            </div>
            <button
              className="btn btn-ghost"
              style={{ width: "100%", justifyContent: "center", marginTop: 6, height: 26, fontSize: 12 }}
              onClick={() => {
                void fingerprintApi.rescan().then(() => void fp.refetch());
              }}
            >
              {t("重新计算指纹", lang)}
            </button>
            <div className="side-note" style={{ marginTop: 6 }}>
              {t("后台持续处理：新入库的曲目会自动排队，不用手动触发。", lang)}
            </div>
          </div>

          <div className="section-title" style={{ margin: "12px 12px 6px" }}>
            {t("本次任务", lang)}
          </div>
          <div style={{ padding: "0 12px" }}>
            <div className="kv">
              <span>{t("类型", lang)}</span>
              <b>{sel ? t(kindLabel(sel.kind)) : "—"}</b>
            </div>
            <div className="kv">
              <span>{t("状态", lang)}</span>
              <b>{sel ? t(statusLabel(sel.status)) : "—"}</b>
            </div>
            <div className="kv">
              <span>{t("总数", lang)}</span>
              <b>{sel && sel.total > 0 ? sel.total : t("待统计")}</b>
            </div>
            <div className="kv">
              <span>{t("已完成", lang)}</span>
              <b>{sel?.progress ?? 0}</b>
            </div>
            <div className="kv">
              <span>{t("创建时间", lang)}</span>
              <b>{sel ? fmtTime(sel.created_at) : "—"}</b>
            </div>
          </div>

          <div className="section-title" style={{ margin: "16px 12px 6px" }}>
            {t("结果", lang)}
          </div>
          <div className="bars">
            <div className="bar-row">
              <span className="lb">{payloadSummary(sel ?? ({} as JobRow)) || t("暂无结果")}</span>
              <span className="bar-track">
                <i className="bar-fill" style={{ width: sel?.status === "done" ? "100%" : "0%" }} />
              </span>
              <span className="val">{sel?.status === "done" ? 1 : 0}</span>
            </div>
          </div>

          <div className="actions panel-actions" style={{ padding: "0 12px" }}>
            <button
              className="btn btn-ghost"
              onClick={() => void ctl("resume")}
              disabled={busy || !sel || sel.status !== "paused"}
            >
              {t("恢复", lang)}
            </button>
            <button
              className="btn btn-subtle"
              onClick={() => void ctl("cancel")}
              disabled={busy || !sel || !isActive(sel)}
            >
              {t("取消任务", lang)}
            </button>
          </div>

          <div className="side-note" style={{ marginTop: 10 }}>
            {t("耗时操作都在后台跑：进度写库、可暂停/取消，关掉页面也会继续。")}
          </div>
        </aside>
      </div>

      <div className="mbar">
        <button
          className="btn btn-ghost"
          onClick={() => void ctl(sel?.status === "paused" ? "resume" : "pause")}
          disabled={busy || !sel || (!isActive(sel) && sel?.status !== "paused")}
        >
          {sel?.status === "paused" ? t("恢复", lang) : t("暂停", lang)}
        </button>
        <button className="btn btn-primary" onClick={() => void ctl("cancel")} disabled={busy || !sel || !isActive(sel)}>
          {t("取消任务", lang)}
        </button>
      </div>

      <Statusbar
        left={
          <>
            <span>
              {running} {t("个任务进行中")}
            </span>
            <span className="sep" />
            <span>{t("任务总数 {n}", { n: jobs.length })}</span>
          </>
        }
        right={
          <a className="link" href="/review">
            {t("复核队列 →")}
          </a>
        }
      />
    </>
  );
}
