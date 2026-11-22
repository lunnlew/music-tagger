import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Appbar } from "../../components/Appbar";
import { SmartBack } from "../../components/SmartBack";
import { t, useLang } from "../../i18n";
import { Statusbar } from "../../components/Statusbar";
import { duplicatesApi, tracksApi } from "../../api/client";

/** 重复文件（对照 design/duplicates.html）。 */
export function DuplicatesPage() {
  const lang = useLang();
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
        <SmartBack />

        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>{t("title.duplicates", lang)}</div>
        <span className="hide-mobile" style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>
          {live ? `${groups.length} 组 · 只报告，不自动删` : "34 组 · 只报告，不自动删"}
        </span>
        <div className="spacer" />
        <button className="btn btn-ghost" onClick={() => { void q.refetch(); setMsg("已按标题+艺术家重新分组（真实指纹任务尚未接入）"); }}>{t("dup.regroup", lang)}</button>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">{t("dup.groups", lang)}</div>
            {side.map(([name, n], i) => (
              <a className={`nav-item${i === sel ? " active" : ""}`} href="/duplicates" key={`${name}-${i}`} onClick={(e) => { e.preventDefault(); setSel(i); }}>
                {name}
                <span className="count">{n}</span>
              </a>
            ))}
            <div className="side-divider" />
            <div className="side-title">{t("dup.basis", lang)}</div>
            <div style={{ padding: "0 8px", fontSize: "var(--t-xs)", color: "var(--muted)", lineHeight: 1.8 }}>
              
              {t("按标题+艺术家聚合（指纹未接入）；")}
              <br />
              
              {t("再按码率、标签完整度排序。")}
            </div>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column", overflow: "auto" }}>
          <div className="report-head">
            <h1>{live && cur ? `${cur.title} · ${cur.count} 个版本` : "以父之名 · 2 个版本"}</h1>
            <div className="meta">
              {live && cur
                ? `元数据候选组（待音频指纹确认）· ${cur.artist || "未知艺术家"} · 合计 ${(cur.total_bytes / 1048576).toFixed(1)} MB`
                : t("dup.note", lang)}
            </div>
            {msg && <div className="meta" style={{ marginTop: 6, color: "var(--text)" }}>{msg}</div>}
          </div>

          {cur ? (
            <div className="dup-group">
              {cur.paths.slice(0, 3).map((path, idx) => (
                <div className={`dup-card${idx === cur.paths.length - 1 ? " on" : ""}`} key={path}>
                  <div className="h">
                    <span>{t("dup.version", lang)} {String.fromCharCode(65 + idx)}{idx === cur.paths.length - 1 ? ` · ${t("dup.keep", lang)}` : ""}</span>
                    <span>{path}</span>
                  </div>
                  <div className="t">{cur.title || "（无标题）"}</div>
                  <div className="spec"><span>{t("组内文件")}</span><b>{cur.count}</b></div>
                  <div className="spec"><span>{t("组总大小")}</span><b>{(cur.total_bytes / 1048576).toFixed(1)} MB</b></div>
                </div>
              ))}
            </div>
          ) : (
            <div className="side-note" style={{ margin: 16 }}>{t("dup.noGroups", lang)}</div>
          )}
          <div style={{ padding: "0 16px 8px", fontSize: "var(--t-xs)", fontWeight: 600, color: "var(--muted)", letterSpacing: ".06em" }}>
            {t("dup.diff", lang)}
          </div>
          <div className="diff-table" style={{ paddingTop: 0 }}>
            {[].map(([k, now, to]: string[]) => (
              <div className="diff-row2 changed" key={k}>
                <span></span><span className="k">{k}</span><span className="now">{now}</span><span className="arrow">→</span><span className="to">{to}</span>
              </div>
            ))}
          </div>
        </main>

        <aside className="panel" style={{ overflow: "auto" }}>
          <div className="section-title" style={{ margin: "12px 12px 6px" }}>{t("建议")}</div>
          <div style={{ padding: "0 12px", fontSize: "var(--t-xs)", color: "var(--muted)", lineHeight: 1.8 }}>
            {t("dup.keepHint", lang)}
          </div>
          <div style={{ padding: "0 12px", marginTop: 10 }}>
            <div className="kv"><span>{t("dup.reclaim", lang)}</span><b>{cur ? `${((cur.total_bytes * (cur.count - 1)) / cur.count / 1048576).toFixed(1)} MB` : "—"}</b></div>
            <div className="kv"><span>{t("dup.others", lang)}</span><b>{`${Math.max(groups.length - 1, 0)} / ${((groups.reduce((s2, g) => s2 + g.total_bytes, 0) - (cur?.total_bytes ?? 0)) / 1048576).toFixed(1)} MB`}</b></div>
            <div className="kv"><span>{t("dup.retention", lang)}</span><b>{t("dup.days", lang)}</b></div>
          </div>
          <div className="actions" style={{ padding: "0 12px", marginTop: 14 }}>
            <button className="btn btn-primary" onClick={() => void trashNonKept()} disabled={busy}>
              {busy ? t("imp.processing", lang) : t("dup.trash", lang)}
            </button>
            <button className="btn btn-ghost" onClick={() => { setSel((s) => Math.min(s + 1, Math.max(groups.length - 1, 0))); setMsg("已忽略本组并切到下一组"); }}>{t("dup.ignore", lang)}</button>
            <button className="btn btn-subtle" onClick={() => setSel((s) => (groups.length ? (s + 1) % groups.length : 0))}>{t("dup.next", lang)}</button>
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
            <span className="hide-sm">{t("dup.criteriaHint", lang)}</span>
          </>
        }
        right={<a className="link" href="/trash">{t("回收区 →")}</a>}
      />
    </>
  );
}