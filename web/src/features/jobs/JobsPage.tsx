import { useEffect, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Appbar } from "../../components/Appbar";
import { SmartBack } from "../../components/SmartBack";
import { t, useLang } from "../../i18n";
import { Statusbar } from "../../components/Statusbar";
import { fingerprintApi, ApiError, jobsApi, type JobRow } from "../../api/client";
const FILES: any[] = [];

const fmtTime = (sec: number) => {
  const d = new Date(sec * 1000);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
};

/** 任务中心（对照 design/jobs.html）：任务列表/进度/控制全部走后端。 */
export function JobsPage() {
  const lang = useLang();
  const qc = useQueryClient();
  const q = useQuery({ queryKey: ["jobs"], queryFn: jobsApi.list, retry: 1 });
  // 指纹后台任务进度（每 10s 刷新）
  const fp = useQuery({
    queryKey: ["fingerprint-state"],
    queryFn: fingerprintApi.state,
    refetchInterval: 10000,
    retry: 0,
  });
  const live = q.data !== undefined;
  const jobs: JobRow[] = q.data?.items ?? [];
  const [selId, setSelId] = useState<number | null>(null);
  const [statusFilter, setStatusFilter] = useState<"all" | "running" | "done" | "failed">("all");
  const [msg, setMsg] = useState<string | null>(null);
  const [lastRefresh, setLastRefresh] = useState<string>("—");
  useEffect(() => {
    if (q.dataUpdatedAt) {
      const d = new Date(q.dataUpdatedAt);
      setLastRefresh(`${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}:${String(d.getSeconds()).padStart(2, "0")}`);
    }
  }, [q.dataUpdatedAt]);
  const [busy, setBusy] = useState(false);
  const sel = jobs.find((j) => j.id === selId) ?? jobs[0];
  useEffect(() => {
    if (selId === null && jobs.length > 0) setSelId(jobs[0].id);
  }, [jobs, selId]);

  const ctl = async (kind: "pause" | "resume" | "cancel") => {
    if (!live || !sel) {
      setMsg("演示数据：接上后端后可控制任务");
      return;
    }
    setBusy(true);
    try {
      if (kind === "pause") await jobsApi.pause(sel.id);
      else if (kind === "resume") await jobsApi.resume(sel.id);
      else await jobsApi.cancel(sel.id);
      setMsg(`已${kind === "pause" ? "暂停" : kind === "resume" ? "恢复" : "取消"}任务 #${sel.id}`);
      void qc.invalidateQueries({ queryKey: ["jobs"] });
    } catch (e) {
      setMsg(e instanceof ApiError ? `操作失败：HTTP ${e.status}` : "操作失败：后端不可达");
    } finally {
      setBusy(false);
    }
  };

  const running = live ? jobs.filter((j) => j.status === "running" || j.status === "queued").length : 1;
  const done = live ? jobs.filter((j) => j.status === "done").length : 12;
  const failed = live ? jobs.filter((j) => j.status === "failed" || j.error).length : 2;
  const pct = sel && sel.total > 0 ? Math.min(Math.round((sel.progress / sel.total) * 100), 100) : 0;

  const filteredJobs = jobs.filter((j) =>
    statusFilter === "all"
      ? true
      : statusFilter === "running"
        ? j.status === "running" || j.status === "queued"
        : statusFilter === "failed"
          ? j.status === "failed" || !!j.error
          : j.status === "done",
  );
  const side: [string, string, string, string][] = live
    ? filteredJobs.slice(0, 8).map((j) => [
        `${j.kind} · #${j.id}`,
        `${fmtTime(j.created_at)} · ${j.progress}/${j.total}`,
        String(j.total > 0 ? Math.round((j.progress / j.total) * 100) : 100),
        j.status === "failed" ? "fail" : j.status === "running" ? "ok" : "",
      ])
    : [];

  return (
    <>
      <Appbar>
        <SmartBack />
        <div style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>{t("任务中心", lang)}</div>
        <div className="spacer" />
        <button className="btn btn-ghost hide-mobile" onClick={() => void q.refetch()} disabled={q.isFetching}>
          {q.isFetching ? t("刷新中…", lang) : t("刷新", lang)}
        </button>
        <button className="btn btn-ghost" onClick={() => void ctl("pause")} disabled={busy}>
          {t("暂停", lang)}
        </button>
      </Appbar>

      <div className="mchips">
        <button className={`chip${statusFilter === "running" ? " active" : ""}`} onClick={() => setStatusFilter("running")}>{t("进行中", lang)} {running}</button>
        <button className={`chip${statusFilter === "done" ? " active" : ""}`} onClick={() => setStatusFilter("done")}>{t("已完成", lang)} {done}</button>
        <button className={`chip${statusFilter === "failed" ? " active" : ""}`} onClick={() => setStatusFilter("failed")}>{t("失败", lang)} {failed}</button>
      </div>

      <div className="shell shell-jobs">
        <aside className="panel">
          <div style={{ padding: "10px 12px 6px", display: "flex", gap: 6 }}>
            <button className={`chip${statusFilter === "running" ? " active" : ""}`} onClick={() => setStatusFilter("running")}>{t("进行中", lang)} {running}</button>
            <button className={`chip${statusFilter === "done" ? " active" : ""}`} onClick={() => setStatusFilter("done")}>{t("已完成", lang)} {done}</button>
            <button className={`chip${statusFilter === "failed" ? " active" : ""}`} onClick={() => setStatusFilter("failed")}>{t("失败", lang)} {failed}</button>
          </div>
          {filteredJobs.length === 0 && live && (
            <div className="side-note" style={{ margin: 12 }}>{t("没有符合条件的任务；点右上「刷新」或切换筛选。", lang)}</div>
          )}
          <div className="queue">
            {side.length === 0 && (
              <div className="task-item">
                <div className="tt">{t("还没有任务")}</div>
                <div className="tm">{t("在曲库点一次「扫描」就会记录任务")}</div>
              </div>
            )}
            {side.map(([tt, tm, w, cls], i) => (
              <a
                className={`task-item${i === 0 ? " active" : ""}`}
                href="/jobs"
                key={`${tt}-${i}`}
                onClick={(e) => {
                  e.preventDefault();
                  if (live && jobs[i]) setSelId(jobs[i].id);
                }}
              >
                <div className="tt">{tt}</div>
                <div className="tm">{tm}</div>
                <div className={`mini-track${cls ? ` ${cls}` : ""}`}>
                  <i style={{ width: `${w}%` }} />
                </div>
              </a>
            ))}
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="progress-head">
            <h1>{live ? `${sel?.kind ?? t("任务")} · #${sel?.id ?? "—"}` : "整理归档 · 42 张专辑"}</h1>
            <div className="meta">
              {msg ??
                (live && sel
                  ? t("{time} 创建 · {status} · {p}/{n}", { time: fmtTime(sel.created_at), status: sel.status, p: sel.progress, n: sel.total })
                  : "14:02 开始 · 已运行 4 分 12 秒 · 目标：/music/{album_artist}/{year} - {album}")}
            </div>
            <div className="big-track">
              <i style={live ? { width: `${pct}%` } : undefined} />
            </div>
          </div>

          <div className="stats">
            <div className="stat ok"><div className="n">{live ? sel?.progress ?? 0 : 312}</div><div className="l">{t("已处理", lang)}</div></div>
            <div className="stat warn"><div className="n">{live ? Math.max((sel?.total ?? 0) - (sel?.progress ?? 0), 0) : 6}</div><div className="l">{t("待处理", lang)}</div></div>
            <div className="stat fail"><div className="n">{live ? (sel?.error ? 1 : 0) : 2}</div><div className="l">{t("失败", lang)}</div></div>
          </div>

          <div style={{ padding: "0 var(--s4) 8px", fontSize: "var(--t-xs)", color: "var(--muted)", display: "flex", gap: 8 }}>
            <span>{q.isFetching ? t("刷新中…", lang) : `${t("最近刷新", lang)} ${lastRefresh}`}</span>
            <span style={{ marginLeft: "auto" }}>
              {live ? `${sel?.progress ?? 0} / ${sel?.total ?? 0}` : "320 / 500"}
            </span>
          </div>

          <div style={{ flex: 1, overflow: "auto" }}>
            {live ? (
              <div className="file-row">
                <span className="p">{sel?.error ?? t("该任务只记录总数，逐文件明细随任务引擎接入")}</span>
                <span className="r">—</span>
                <span className="r">
                  <span className={`badge ${sel?.error ? "fail" : "ok"}`}>
                    {sel?.error ? "错误" : t("正常")}
                  </span>
                </span>
              </div>
            ) : (
              FILES.map(([p, r, cls, label]) => (
                <div className="file-row" key={p}>
                  <span className="p">{p}</span>
                  <span className="r">{r}</span>
                  <span className="r">
                    <span className={`badge ${cls}`}>{label}</span>
                  </span>
                </div>
              ))
            )}
          </div>
        </main>

        <aside className="panel">
          <div className="section-title" style={{ margin: "12px 12px 6px" }}>{t("音频指纹", lang)}</div>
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

          <div className="section-title" style={{ margin: "12px 12px 6px" }}>{t("本次任务", lang)}</div>
          <div style={{ padding: "0 12px" }}>
            <div className="kv"><span>{t("状态", lang)}</span><b>{live ? sel?.status ?? "—" : "running"}</b></div>
            <div className="kv"><span>{t("总数", lang)}</span><b>{live ? sel?.total ?? 0 : 500}</b></div>
            <div className="kv"><span>{t("已完成", lang)}</span><b>{live ? sel?.progress ?? 0 : 320}</b></div>
            <div className="kv"><span>{t("创建时间", lang)}</span><b>{live && sel ? fmtTime(sel.created_at) : "14:02"}</b></div>
            <div className="kv"><span>{t("可整体回退", lang)}</span><b>{sel?.kind === "scan" ? t("不涉及写入", lang) : t("是")}</b></div>
          </div>

          <div className="section-title" style={{ margin: "16px 12px 6px" }}>{t("失败原因", lang)}</div>
          <div className="bars">
            {live ? (
              <div className="bar-row">
                <span className="lb">{sel?.error ?? t("无", lang)}</span>
                <span className="bar-track"><i className="bar-fill" style={{ width: sel?.error ? "100%" : "0%" }} /></span>
                <span className="val">{sel?.error ? 1 : 0}</span>
              </div>
            ) : (
              <>
                <div className="bar-row low"><span className="lb">{t("文件被占用")}</span><span className="bar-track"><i className="bar-fill" style={{ width: "50%" }} /></span><span className="val">1</span></div>
                <div className="bar-row low"><span className="lb">{t("权限不足")}</span><span className="bar-track"><i className="bar-fill" style={{ width: "50%" }} /></span><span className="val">1</span></div>
                <div className="bar-row"><span className="lb">{t("目标冲突")}</span><span className="bar-track"><i className="bar-fill" style={{ width: "100%" }} /></span><span className="val">6</span></div>
              </>
            )}
          </div>

          <div className="actions panel-actions" style={{ padding: "0 12px" }}>
            <button className="btn btn-ghost" onClick={() => void ctl("resume")} disabled={busy}>
              {t("恢复", lang)}
            </button>
            <button className="btn btn-subtle" onClick={() => void ctl("cancel")} disabled={busy}>
              {t("取消任务", lang)}
            </button>
          </div>

          <div className="side-note" style={{ marginTop: 10 }}>
            
            {t("失败不会中断整批；整批结束后可一键反向撤销，文件会回到原路径。")}
          </div>
        </aside>
      </div>

      <div className="mbar">
        <button className="btn btn-ghost" onClick={() => void ctl("pause")} disabled={busy}>
          {t("暂停", lang)}
        </button>
        <button className="btn btn-primary" onClick={() => void ctl("cancel")} disabled={busy}>
          {t("取消任务", lang)}
        </button>
      </div>

      <Statusbar
        left={
          <>
            <span>{running}  {t("个任务进行中")}</span>
            <span className="sep" />
            <span>
              {live ? t("任务总数 {n}", { n: jobs.length }) : t("尚未记录任务")}
            </span>
          </>
        }
        right={<a className="link" href="/review">{t("复核队列 →")}</a>}
      />
    </>
  );
}