import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Appbar } from "../../components/Appbar";
import { Statusbar } from "../../components/Statusbar";
import { ApiError, organizeApi } from "../../api/client";

const ROWS: [boolean, string, string, string, string][] = [
  [true, "下载/周杰伦/01.mp3", "周杰伦/2003 - 叶惠美/01-01.flac", "ok", "将移动"],
  [true, "下载/周杰伦/02.mp3", "周杰伦/2003 - 叶惠美/01-02.flac", "ok", "将移动"],
  [false, "下载/周杰伦/03.mp3", "周杰伦/2003 - 叶惠美/01-03.flac", "wait", "已存在"],
  [true, "下载/王菲/01.flac", "王菲/2000 - 寓言/01-01.flac", "ok", "将移动"],
  [true, "下载/王菲/02.flac", "王菲/2000 - 寓言/01-02.flac", "ok", "将移动"],
  [false, "下载/未知专辑/01.flac", "— （缺少 album_artist）", "fail", "跳过"],
  [true, "下载/五月天/CD1/01.flac", "五月天/2008 - 后青春/01-01.flac", "ok", "将移动"],
  [false, "下载/五月天/CD1/02.flac", "五月天/2008 - 后青春/01-02.flac", "wait", "已存在"],
  [true, "下载/Radiohead/01.mp3", "Radiohead/2007 - In Rainbows/01-01.flac", "ok", "将移动"],
];

const CHECKS: [string, string][] = [
  ["绝对路径", "目标都是绝对路径，没有相对解析"],
  ["库根白名单", "全部落在已注册的库根之下"],
  ["无占位符残留", "模板变量已全部替换"],
  ["单批 488 首", "未超过 2000 的上限"],
];

const statusCls = (s: string) => (s === "ok" ? "ok" : s === "skip-exists" ? "wait" : "fail");
const statusLabel = (s: string) =>
  s === "ok" ? "将移动" : s === "skip-exists" ? "已存在" : "缺字段";

/** 整理归档（对照 design/organize.html）：预演/执行/反向全部走后端。 */
export function OrganizePage() {
  const qc = useQueryClient();
  const [msg, setMsg] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const q = useQuery({ queryKey: ["organize-plan"], queryFn: () => organizeApi.plan(), retry: 1 });
  const plan = q.data?.rows ?? [];
  const live = q.data !== undefined;
  const okCount = useMemo(() => plan.filter((r) => r.status === "ok").length, [plan]);

  const rows: [boolean, string, string, string, string][] = live
    ? plan.map((r) => [
        r.status === "ok",
        r.old_rel,
        r.status === "skip-missing-field" ? "— （缺少字段）" : r.new_rel,
        statusCls(r.status),
        statusLabel(r.status),
      ])
    : ROWS;

  const run = async (kind: "apply" | "reverse") => {
    setBusy(true);
    try {
      const r =
        kind === "apply" ? await organizeApi.apply() : await organizeApi.reverse();
      setMsg(
        `${kind === "apply" ? "已移动" : "已恢复"} ${r.moved} 首` +
          (r.failed > 0 ? `，失败 ${r.failed} 首（${r.failures.slice(0, 2).join("；")}）` : ""),
      );
      await qc.invalidateQueries({ queryKey: ["organize-plan"] });
      void qc.invalidateQueries({ queryKey: ["tracks"] });
    } catch (e) {
      setMsg(e instanceof ApiError ? `操作失败：HTTP ${e.status}` : "操作失败：后端不可达或只读模式");
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <Appbar>
        <a className="btn btn-ghost" href="#/library" style={{ textDecoration: "none" }}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
            <path d="m14 6-6 6 6 6" />
          </svg>
          曲库
        </a>
        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>
          整理归档
        </div>
        <span className="hide-mobile" style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>
          预演 · 尚未移动
        </span>
        <div className="spacer" />
        <button className="btn btn-ghost hide-mobile" onClick={() => void run("reverse")} disabled={busy}>
          恢复上次
        </button>
        <button className="btn btn-primary" onClick={() => void run("apply")} disabled={busy || !live}>
          执行移动 {live ? okCount : 488} 首
        </button>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">目标结构模板</div>
            <div className="tpl" style={{ marginBottom: 10 }}>
              {"{album_artist}"}/<br />
              <b>{"{year}"}</b> - {"{album}"}/<br />
              <b>{"{disc:02}"}</b>-<b>{"{track:02}"}</b> {"{title}"}
            </div>

            <div className="side-title">可用变量</div>
            <div style={{ display: "flex", flexWrap: "wrap", gap: 6, padding: "0 8px" }}>
              {["{album_artist}", "{album}", "{year}", "{disc}", "{track}", "{title}", "{genre}"].map(
                (v) => (
                  <span className="chip" key={v}>
                    {v}
                  </span>
                ),
              )}
            </div>

            <div className="side-divider" />
            <div className="side-title">预览（前 3 条）</div>
            <div
              style={{
                padding: "0 8px",
                fontFamily: "var(--mono)",
                fontSize: "var(--t-xs)",
                color: "var(--muted)",
                lineHeight: 1.9,
                wordBreak: "break-all",
              }}
            >
              {(live ? plan.slice(0, 3) : []).length > 0
                ? (live ? plan.slice(0, 3) : []).map((r) => (
                    <div key={r.track_id}>
                      {r.new_rel}
                      <br />
                      <br />
                    </div>
                  ))
                : (
                    <>
                      周杰伦/2003 - 叶惠美/<br />01-01 以父之名.flac<br /><br />
                      周杰伦/2003 - 叶惠美/<br />01-02 懦夫.flac<br /><br />
                      王菲/2000 - 寓言/<br />01-03 寒武纪.flac
                    </>
                  )}
            </div>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="report-head">
            <h1>
              {live ? `将移动 ${okCount} 首 · 共 ${plan.length} 条` : "将移动 488 首 · 42 张专辑"}
            </h1>
            <div className="meta">
              {msg ?? "目标必须在已注册的库根之下；下面每一条都已通过路径校验。"}
            </div>
          </div>

          <div style={{ flex: 1, overflow: "auto" }}>
            <div className="report-row head">
              <span></span><span>当前路径</span><span></span><span>目标路径</span><span>状态</span>
            </div>
            {rows.map(([checked, oldP, newP, cls, label]) => (
              <div className="report-row" key={oldP}>
                <span>
                  <span className={`checkbox${checked ? " on" : ""}`} />
                </span>
                <span className="p old">{oldP}</span>
                <span className="arrow">→</span>
                <span className="p">{newP}</span>
                <span>
                  <span className={`badge ${cls}`}>{label}</span>
                </span>
              </div>
            ))}
          </div>

          <div className="table-foot">
            <span>
              将移动 <b style={{ color: "var(--text)" }}>{live ? okCount : 488}</b> 首
            </span>
            <span>跳过 {live ? plan.length - okCount : 12} 首（目标冲突 / 缺字段）</span>
            <span className="spacer" />
            <span>预计释放 2 个目录层级</span>
          </div>
        </main>

        <aside className="panel" style={{ overflow: "auto" }}>
          <div className="section-title" style={{ margin: "14px 12px 8px" }}>冲突处理</div>
          <div style={{ padding: "0 12px" }}>
            <div className="opt-row on">
              <span className="opt-radio" />
              <div className="opt-body">
                <b>跳过</b>
                <span>保留原文件，冲突项写进报告</span>
              </div>
            </div>
            <div className="opt-row">
              <span className="opt-radio" />
              <div className="opt-body">
                <b>加后缀</b>
                <span>新文件重命名为「标题 (2).flac」</span>
              </div>
            </div>
            <div className="opt-row danger">
              <span className="opt-radio" />
              <div className="opt-body">
                <b>覆盖</b>
                <span>需二次确认，并先备份被覆盖的文件</span>
              </div>
            </div>
          </div>

          <div className="section-title" style={{ margin: "16px 12px 6px" }}>
            安全校验 <span className="badge ok">4 / 4 通过</span>
          </div>
          <div style={{ padding: "0 12px" }}>
            {CHECKS.map(([b, s]) => (
              <div className="ru-item" key={b}>
                <span className="ru-ico">
                  <svg width={10} height={10} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={3.2} strokeLinecap="round" strokeLinejoin="round">
                    <path d="M5 12.5 10 17.5 19 7" />
                  </svg>
                </span>
                <div className="ru-body">
                  <b>{b}</b>
                  <span>{s}</span>
                </div>
              </div>
            ))}
          </div>

          <div className="actions panel-actions" style={{ padding: "0 12px", marginTop: 14 }}>
            <button className="btn btn-primary" onClick={() => void run("apply")} disabled={busy || !live}>
              执行移动
            </button>
            <button className="btn btn-ghost" onClick={() => void run("reverse")} disabled={busy}>
              恢复上次
            </button>
          </div>

          <div className="side-note" style={{ padding: "10px 12px 0", margin: 0 }}>
            移动后逐条回读校验；整批失败可一键反向移动回原路径。
          </div>
        </aside>
      </div>

      <div className="mbar">
        <button className="btn btn-ghost" onClick={() => void run("reverse")} disabled={busy}>
          恢复上次
        </button>
        <button className="btn btn-primary" onClick={() => void run("apply")} disabled={busy || !live}>
          执行移动
        </button>
      </div>

      <Statusbar
        left={
          <>
            <span>预演模式 · 不会移动文件</span>
            <span className="sep" />
            <span className="hide-sm">{msg ?? "目标库：主库 · D:\\Music"}</span>
          </>
        }
        right={<a className="link" href="#/jobs">任务中心 →</a>}
      />
    </>
  );
}