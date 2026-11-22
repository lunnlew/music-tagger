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
  const metaGroups = q.data?.groups ?? [];
  const exactGroups = q.data?.exact ?? [];
  // 默认先看「确定重复」（指纹相同），没有再看元数据候选
  const [mode, setMode] = useState<"exact" | "meta">("exact");
  const exactEmpty = exactGroups.length === 0;
  const effMode: "exact" | "meta" = mode === "exact" && exactEmpty ? "meta" : mode;
  const shown = effMode === "exact" ? exactGroups : metaGroups;
  const live = metaGroups.length > 0 || exactGroups.length > 0;
  const [sel, setSel] = useState(0);
  const [msg, setMsg] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const cur = shown[Math.min(sel, Math.max(shown.length - 1, 0))];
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
    ? shown.slice(0, 8).map((g) => [`${g.title}`, String(g.count)] as [string, string])
    : [];
  return (
    <>
      <Appbar>
        <SmartBack />

        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>{t("重复文件", lang)}</div>
        <span className="hide-mobile" style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>
          {t("确定 {a} 组 · 疑似 {b} 组 · 只报告，不自动删", {
            a: exactGroups.length,
            b: metaGroups.length,
          })}
        </span>
        <div className="spacer" />
        <button
          className={`chip${effMode === "exact" ? " active" : ""}`}
          onClick={() => { setMode("exact"); setSel(0); }}
          title={t("按音频指纹判定，字节完全相同")}
        >
          {t("确定重复", lang)} {exactGroups.length}
        </button>
        <button
          className={`chip${effMode === "meta" ? " active" : ""}`}
          onClick={() => { setMode("meta"); setSel(0); }}
          title={t("标题+艺术家相同，可能是不同版本")}
        >
          {t("疑似重复", lang)} {metaGroups.length}
        </button>
        <button className="btn btn-ghost" onClick={() => { void q.refetch(); setMsg("已重新分组：确定重复按指纹，疑似重复按标题+艺术家"); }}>{t("重新分组", lang)}</button>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">{t("重复组", lang)}</div>
            {side.map(([name, n], i) => (
              <a className={`nav-item${i === sel ? " active" : ""}`} href="/duplicates" key={`${name}-${i}`} onClick={(e) => { e.preventDefault(); setSel(i); }}>
                {name}
                <span className="count">{n}</span>
              </a>
            ))}
            <div className="side-divider" />
            <div className="side-title">{t("判定依据", lang)}</div>
            <div style={{ padding: "0 8px", fontSize: "var(--t-xs)", color: "var(--muted)", lineHeight: 1.8 }}>
              
              {effMode === "exact"
                ? t("按音频指纹聚合：指纹完全相同才归为一组，可放心删除多余副本。")
                : t("按标题+艺术家聚合：可能是同一首的不同版本/不同编码，删除前请试听确认。")}
              <br />
              {t("删除永远走回收区，30 天内可恢复。")}
            </div>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column", overflow: "auto" }}>
          <div className="report-head">
            <h1>{live && cur ? t("{title} · {n} 个版本", { title: cur.title, n: cur.count }) : t("没有重复组")}</h1>
            <div className="meta">
              {live && cur
                ? effMode === "exact"
                  ? t("指纹完全相同（确定重复）· 指纹 {fp} · 合计 {size} MB", { fp: String((cur as { fp?: string }).fp ?? "").slice(0, 12), size: (cur.total_bytes / 1048576).toFixed(1) })
                  : t("元数据候选组（标题+艺术家相同，待指纹确认）· {artist} · 合计 {size} MB", { artist: cur.artist || t("未知艺术家"), size: (cur.total_bytes / 1048576).toFixed(1) })
                : t("按标题+艺术家聚合的重复组：音频指纹尚未接入，这里只报告疑似重复，不做同曲判定。", lang)}
            </div>
            {msg && <div className="meta" style={{ marginTop: 6, color: "var(--text)" }}>{msg}</div>}
          </div>

          {cur ? (
            <div className="dup-group">
              {cur.paths.slice(0, 3).map((path, idx) => (
                <div className={`dup-card${idx === cur.paths.length - 1 ? " on" : ""}`} key={path}>
                  <div className="h">
                    <span>{t("版本", lang)} {String.fromCharCode(65 + idx)}{idx === cur.paths.length - 1 ? ` · ${t("建议保留", lang)}` : ""}</span>
                    <span>{path}</span>
                  </div>
                  <div className="t">{cur.title || t("（无标题）")}</div>
                  <div className="spec"><span>{t("组内文件")}</span><b>{cur.count}</b></div>
                  <div className="spec"><span>{t("组总大小")}</span><b>{(cur.total_bytes / 1048576).toFixed(1)} MB</b></div>
                </div>
              ))}
            </div>
          ) : (
            <div className="side-note" style={{ margin: 16 }}>{t("没有重复组", lang)}</div>
          )}
          <div style={{ padding: "0 16px 8px", fontSize: "var(--t-xs)", fontWeight: 600, color: "var(--muted)", letterSpacing: ".06em" }}>
            {t("两版差异", lang)}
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
            {t("保留 <b>版本 B</b>（无损 + 标签完整），把版本 A 移到回收区。", lang)}
          </div>
          <div style={{ padding: "0 12px", marginTop: 10 }}>
            <div className="kv"><span>{t("可回收空间", lang)}</span><b>{cur ? `${((cur.total_bytes * (cur.count - 1)) / cur.count / 1048576).toFixed(1)} MB` : "—"}</b></div>
            <div className="kv"><span>{t("本组以外", lang)}</span><b>{`${Math.max(shown.length - 1, 0)} / ${((shown.reduce((s2, g) => s2 + g.total_bytes, 0) - (cur?.total_bytes ?? 0)) / 1048576).toFixed(1)} MB`}</b></div>
            <div className="kv"><span>{t("回收区保留", lang)}</span><b>{t("30 天", lang)}</b></div>
          </div>
          <div className="actions" style={{ padding: "0 12px", marginTop: 14 }}>
            <button className="btn btn-primary" onClick={() => void trashNonKept()} disabled={busy}>
              {busy ? t("处理中…", lang) : t("移到回收区", lang)}
            </button>
            <button className="btn btn-ghost" onClick={() => { setSel((s) => Math.min(s + 1, Math.max(shown.length - 1, 0))); setMsg("已忽略本组并切到下一组"); }}>{t("忽略本组", lang)}</button>
            <button className="btn btn-subtle" onClick={() => setSel((s) => (shown.length ? (s + 1) % shown.length : 0))}>{t("下一组", lang)}</button>
          </div>
          <div className="side-note" style={{ marginTop: 12, padding: "0 12px" }}>
            
            {t("删除永远不会直接执行：先移到 `.mt-trash`，30 天内可整批恢复。")}
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <>
            <span>{live ? t("{a} / 共 {b} 组", { a: Math.min(sel + 1, shown.length), b: shown.length }) : "0 / 0"}</span>
            <span className="sep" />
            <span className="hide-sm">{t("按标题+艺术家判定，不看文件名", lang)}</span>
          </>
        }
        right={<a className="link" href="/trash">{t("回收区 →")}</a>}
      />
    </>
  );
}