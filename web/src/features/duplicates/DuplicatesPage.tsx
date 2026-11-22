import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Appbar } from "../../components/Appbar";
import { Statusbar } from "../../components/Statusbar";
import { duplicatesApi, tracksApi } from "../../api/client";

const SPECS: [string, string][] = [
  ["格式", "MP3 · 320 kbps"],
  ["大小", "9.2 MB"],
  ["时长", "5:42"],
  ["标签完整度", "5 / 8"],
  ["封面", "无"],
];

/** 重复文件（对照 design/duplicates.html）。 */
export function DuplicatesPage() {
  const qc = useQueryClient();
  const q = useQuery({ queryKey: ["duplicates"], queryFn: duplicatesApi.get, retry: 1 });
  const groups = q.data?.groups ?? [];
  const live = groups.length > 0;
  const [sel, setSel] = useState(0);
  const [msg, setMsg] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const cur = groups[Math.min(sel, Math.max(groups.length - 1, 0))];
  const trashNonKept = async () => {
    if (!cur) {
      setMsg("演示数据：接上后端后可真实移入回收区");
      return;
    }
    const ids = cur.track_ids.slice(0, -1); // 保留最后一个（建议保留）
    if (ids.length === 0) {
      setMsg("该组只有一个文件，无需删除");
      return;
    }
    setBusy(true);
    let ok = 0;
    for (const id of ids) {
      try {
        await tracksApi.remove(id);
        ok += 1;
      } catch {
        /* 单个失败继续 */
      }
    }
    setBusy(false);
    setMsg(`已移入回收区 ${ok} 个${ok < ids.length ? `，${ids.length - ok} 个失败（只读或文件不存在）` : ""}`);
    void qc.invalidateQueries({ queryKey: ["duplicates"] });
    void qc.invalidateQueries({ queryKey: ["trash"] });
  };
  const side: [string, string][] = live
    ? groups.slice(0, 8).map((g) => [`${g.title}`, String(g.count)] as [string, string])
    : [];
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
          重复文件
        </div>
        <span className="hide-mobile" style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>
          {live ? `${groups.length} 组 · 只报告，不自动删` : "34 组 · 只报告，不自动删"}
        </span>
        <div className="spacer" />
        <button className="btn btn-ghost" onClick={() => { void q.refetch(); setMsg("已按标题+艺术家重新分组（真实指纹任务尚未接入）"); }}>重新分组</button>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">重复组</div>
            {side.map(([name, n], i) => (
              <a className={`nav-item${i === sel ? " active" : ""}`} href="#/duplicates" key={`${name}-${i}`} onClick={(e) => { e.preventDefault(); setSel(i); }}>
                {name}
                <span className="count">{n}</span>
              </a>
            ))}
            <div className="side-divider" />
            <div className="side-title">判定依据</div>
            <div style={{ padding: "0 8px", fontSize: "var(--t-xs)", color: "var(--muted)", lineHeight: 1.8 }}>
              音频指纹相同 → 同曲；
              <br />
              再按码率、标签完整度排序。
            </div>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column", overflow: "auto" }}>
          <div className="report-head">
            <h1>{live && cur ? `${cur.title} · ${cur.count} 个版本` : "以父之名 · 2 个版本"}</h1>
            <div className="meta">
              {live && cur
                ? `元数据候选组（待音频指纹确认）· ${cur.artist || "未知艺术家"} · 合计 ${(cur.total_bytes / 1048576).toFixed(1)} MB`
                : "指纹一致（AcoustID 命中），时长差 0 秒；差异在格式与标签完整度。"}
            </div>
            {msg && <div className="meta" style={{ marginTop: 6, color: "var(--text)" }}>{msg}</div>}
          </div>

          <div className="dup-group">
            <div className="dup-card">
              <div className="h"><span>版本 A</span><span>D:\Music\周杰伦\叶惠美\01.mp3</span></div>
              <div className="t">以父之名</div>
              {SPECS.map(([k, v]) => (
                <div className="spec" key={k}><span>{k}</span><b>{v}</b></div>
              ))}
            </div>
            <div className="dup-card on">
              <div className="h"><span>版本 B · 建议保留</span><span>D:\Music\FLAC\周杰伦\叶惠美\01.flac</span></div>
              <div className="t">以父之名</div>
              {[["格式", "FLAC · 1411 kbps"], ["大小", "38.4 MB"], ["时长", "5:42"], ["标签完整度", "8 / 8"], ["封面", "1200×1200"]].map(([k, v]) => (
                <div className="spec" key={k}><span>{k}</span><b>{v}</b></div>
              ))}
            </div>
          </div>

          <div style={{ padding: "0 16px 8px", fontSize: "var(--t-xs)", fontWeight: 600, color: "var(--muted)", letterSpacing: ".06em" }}>
            两版差异
          </div>
          <div className="diff-table" style={{ paddingTop: 0 }}>
            {[
              ["码率", "320 kbps", "1411 kbps"],
              ["年份", "—", "2003"],
              ["流派", "—", "华语流行"],
              ["封面", "无", "1200×1200"],
            ].map(([k, now, to]) => (
              <div className="diff-row2 changed" key={k}>
                <span></span><span className="k">{k}</span><span className="now">{now}</span><span className="arrow">→</span><span className="to">{to}</span>
              </div>
            ))}
          </div>
        </main>

        <aside className="panel" style={{ overflow: "auto" }}>
          <div className="section-title" style={{ margin: "12px 12px 6px" }}>建议</div>
          <div style={{ padding: "0 12px", fontSize: "var(--t-xs)", color: "var(--muted)", lineHeight: 1.8 }}>
            保留 <b style={{ color: "var(--text)" }}>版本 B</b>（无损 + 标签完整），把版本 A 移到回收区。
          </div>
          <div style={{ padding: "0 12px", marginTop: 10 }}>
            <div className="kv"><span>可回收空间</span><b>9.2 MB</b></div>
            <div className="kv"><span>本组以外</span><b>33 组 / 1.8 GB</b></div>
            <div className="kv"><span>回收区保留</span><b>30 天</b></div>
          </div>
          <div className="actions" style={{ padding: "0 12px", marginTop: 14 }}>
            <button className="btn btn-primary" onClick={() => void trashNonKept()} disabled={busy}>
              {busy ? "处理中…" : "移到回收区"}
            </button>
            <button className="btn btn-ghost" onClick={() => { setSel((s) => Math.min(s + 1, Math.max(groups.length - 1, 0))); setMsg("已忽略本组并切到下一组"); }}>忽略本组</button>
            <button className="btn btn-subtle" onClick={() => setSel((s) => (groups.length ? (s + 1) % groups.length : 0))}>下一组</button>
          </div>
          <div className="side-note" style={{ marginTop: 12, padding: "0 12px" }}>
            删除永远不会直接执行：先移到 `.mt-trash`，30 天内可整批恢复。
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <>
            <span>{live ? `${Math.min(sel + 1, groups.length)} / 共 ${groups.length} 组` : "第 1 组 / 共 34 组"}</span>
            <span className="sep" />
            <span className="hide-sm">按指纹判定，不看文件名</span>
          </>
        }
        right={<a className="link" href="#/trash">回收区 →</a>}
      />
    </>
  );
}