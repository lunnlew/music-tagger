import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Appbar } from "../../components/Appbar";
import { SmartBack } from "../../components/SmartBack";
import { t, useLang } from "../../i18n";
import { Statusbar } from "../../components/Statusbar";
import { encodingApi, tracksApi, type EncRow } from "../../api/client";

const RULES: [string, string][] = [
  ["enc.r1", "enc.r1d"],
  ["enc.r2", "enc.r2d"],
  ["enc.r3", "enc.r3d"],
  ["enc.r4", "enc.r4d"],
];

const baseName = (p: string) => p.split("/").pop() ?? p;

/** 编码修复（对照 design/encoding.html）：体检走 /api/encoding/scan，修复走 /api/patches。 */
export function EncodingPage() {
  const lang = useLang();
  const qc = useQueryClient();
  const q = useQuery({ queryKey: ["encoding-scan"], queryFn: () => encodingApi.scan(), retry: 1 });
  const [msg, setMsg] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const live = q.data !== undefined;
  const rows = q.data?.rows ?? [];
  const repairRows = useMemo(() => rows.filter((r) => r.status === "repair"), [rows]);
  const ambiguous = rows.filter((r) => r.status === "ambiguous").length;
  const [filter, setFilter] = useState<"all" | "repair" | "ambiguous">("all");
  const shown = filter === "all" ? rows : filter === "repair" ? repairRows : rows.filter((r) => r.status === "ambiguous");

  const display: [boolean, string, string, string, string, string][] = live
    ? shown.map((r: EncRow) => [
        r.status === "repair",
        baseName(r.path),
        r.current,
        r.proposed ?? "—",
        r.status === "repair" ? "自动识别" : "待确认",
        r.status === "repair" ? "—" : "—",
      ])
    : [];

  const runFix = async () => {
    if (!live) {
      setMsg("演示数据：接上后端后会真正修复");
      return;
    }
    const todo = repairRows.slice(0, 100);
    if (todo.length === 0) {
      setMsg("没有可自动修复的条目");
      return;
    }
    setBusy(true);
    let ok = 0;
    let fail = 0;
    for (const r of todo) {
      try {
        await tracksApi.patch({
          track_id: r.track_id,
          changes: [{ field: r.field, from: r.current, to: r.proposed }],
          source: { kind: "User" },
          request_id: `enc-${r.track_id}-${r.field}-${r.proposed?.length ?? 0}`,
        });
        ok += 1;
      } catch {
        fail += 1;
      }
    }
    setBusy(false);
    setMsg(`修复完成：成功 ${ok} 条${fail ? `，失败 ${fail} 条（只读模式或文件不可写）` : ""}`);
    await q.refetch();
    void qc.invalidateQueries({ queryKey: ["tracks"] });
  };

  return (
    <>
      <Appbar>
        <SmartBack />
        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>{t("title.encoding", lang)}</div>
        <span className="hide-mobile" style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>
          
          {t("预演 · 尚未写入")}
        </span>
        <div className="spacer" />
        <button className="btn btn-ghost" onClick={() => void q.refetch()} disabled={busy}>
          {t("enc.recheck", lang)}
        </button>
        <button className="btn btn-primary" onClick={() => void runFix()} disabled={busy}>
          {busy ? "修复中…" : `${t("enc.runFix", lang)} ${repairRows.length}`}
        </button>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">{t("enc.results", lang)}</div>
            {rows.length === 0 && !q.isLoading && (
              <div className="side-note" style={{ margin: "0 8px 6px" }}>{t("enc.empty", lang)}</div>
            )}
            <div style={{ padding: "0 8px" }}>
              <div className="al-card">
                <div className="al-head">
                  <span className="al-num">
                    {rows.length}
                    <span>/{q.data?.scanned ?? 0}</span>
                  </span>
                  <span className="badge wait">{t("疑似乱码")}</span>
                </div>
                <div className="det-bar">
                  <i
                    className="ok"
                    style={{
                      width: live
                        ? `${Math.round((repairRows.length / Math.max(rows.length, 1)) * 100)}%`
                        : "86%",
                    }}
                  />
                  <i className="warn" style={{ width: "14%" }} />
                </div>
                <div className="al-legend">
                  <span>
                    <i className="dot ok" />
                    
                    {t("可自动修")} {repairRows.length}
                  </span>
                  <span>
                    <i className="dot warn" />
                    
                    {t("待确认")} {ambiguous}
                  </span>
                </div>
              </div>
              <div className="side-note" style={{ padding: "10px 0 0", margin: 0 }}>
                {live
                  ? `${t("enc.scanned", lang).replace("{n}", String(q.data?.scanned ?? 0))}`
                  : t("enc.ambiguousNote", lang)}
              </div>
            </div>

            <div className="side-divider" />
            <div className="side-title">{t("筛选")}</div>
            <a className={`nav-item${filter === "all" ? " active" : ""}`} href="/encoding" onClick={(e) => { e.preventDefault(); setFilter("all"); }}>
              {t("common.all", lang)}<span className="count">{rows.length}</span>
            </a>
            <a className={`nav-item${filter === "repair" ? " active" : ""}`} href="/encoding" onClick={(e) => { e.preventDefault(); setFilter("repair"); }}>
              {t("enc.highConf", lang)}<span className="count">{repairRows.length}</span>
            </a>
            <a className={`nav-item warn${filter === "ambiguous" ? " active" : ""}`} href="/encoding" onClick={(e) => { e.preventDefault(); setFilter("ambiguous"); }}>
              {t("nav.pending", lang)}<span className="count">{ambiguous}</span>
            </a>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="report-head">
            <h1>{rows.length}  {t("个字段疑似编码错误")}</h1>
            <div className="meta">
              {msg ??
                t("enc.hint", lang)}
            </div>
          </div>

          <div style={{ flex: 1, overflow: "auto" }}>
            <div className="enc-row head">
              <span></span><span>{t("文件")}</span><span>{t("当前值")}</span><span>{t("修复后")}</span><span>{t("编码")}</span>
              <span style={{ textAlign: "right" }}>{t("置信度")}</span>
            </div>
            {display.length === 0 && (
              <div className="enc-row">
                <span></span>
                <span className="f">{t("没有发现编码问题")}</span>
                <span className="bad">—</span>
                <span className="good">—</span>
                <span className="enc">—</span>
                <span className="conf">—</span>
              </div>
            )}
            {display.map(([checked, file, bad, good, enc, conf], i) => (
              <div className="enc-row" key={`${file}-${i}`}>
                <span>
                  <span className={`checkbox${checked ? " on" : ""}`} />
                </span>
                <span className="f">{file}</span>
                <span className="bad">{bad}</span>
                <span className="good">{good}</span>
                <span className="enc">{enc}</span>
                <span className="conf">{conf}</span>
              </div>
            ))}
          </div>

          <div className="table-foot">
            <span>
              {t("enc.willModify", lang).replace("{n}", String(repairRows.length))}
            </span>
            <span>{t("enc.skipAmbiguous", lang).replace("{n}", String(ambiguous))}</span>
            <span className="spacer" />
            <span>{t("enc.snapshotHint", lang)}</span>
          </div>
        </main>

        <aside className="panel" style={{ overflow: "auto" }}>
          <div className="section-title" style={{ margin: "14px 12px 6px" }}>{t("enc.rules", lang)}</div>
          <div style={{ padding: "0 12px" }}>
            {RULES.map(([bk, sk]) => (
              <div className="ru-item" key={bk}>
                <span className="ru-ico">
                  <svg width={10} height={10} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={3.2} strokeLinecap="round" strokeLinejoin="round">
                    <path d="M5 12.5 10 17.5 19 7" />
                  </svg>
                </span>
                <div className="ru-body">
                  <b>{t(bk, lang)}</b>
                  <span>{t(sk, lang)}</span>
                </div>
              </div>
            ))}
          </div>

          <div className="section-title" style={{ margin: "16px 12px 6px" }}>{t("enc.after", lang)}</div>
          <div style={{ padding: "0 12px" }}>
            <div className="kv"><span>{t("enc.versionPerTrack", lang)}</span><b>{t("enc.versionPerTrack", lang)}</b></div>
            <div className="kv"><span>{t("可回退")}</span><b style={{ color: "var(--success)" }}>{t("是")}</b></div>
            <div className="kv"><span>{t("预计耗时")}</span><b>{live ? "随文件数增长" : "约 40 秒"}</b></div>
          </div>

          <div className="side-note" style={{ padding: "10px 12px 0", margin: 0 }}>
            
            {t("原始编码会写进历史，出问题可一键退回修复前。")}
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <>
            <span>{t("预演模式 · 不会写盘")}</span>
            <span className="sep" />
            <span className="hide-sm">
              {live ? `已体检 ${q.data?.scanned ?? 0} 首 · 命中 ${rows.length}` : "上次编码修复：3 天前 · 修改 1,908 首"}
            </span>
          </>
        }
        right={<a className="link" href="/jobs">{t("任务中心 →")}</a>}
      />
    </>
  );
}