import { useMemo, useState } from "react";
import { Link } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AppShell } from "../../components/AppShell";
import { t, useLang } from "../../i18n";
import { encodingApi, tracksApi, type EncRow } from "../../api/client";

const RULES: [string, string][] = [
  ["多编码打分", "GB18030 / BIG5 / Shift-JIS / cp1252 分别解码，取最高分"],
  ["歧义不写", "前两名分差 < 0.15 时保留原值，标为待确认"],
  ["西文保护", "已是合法 UTF-8 或含重音字母的标签不动"],
  ["整批可退", "记为一条 fix_encoding 版本，可一键退回"],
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
        r.status === "repair" ? t("自动识别", lang) : t("待确认", lang),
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
          // 手动写入：不走分级自动化，置信度不适用
          confidence: null,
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
    <AppShell
      mainClassName="plain"
      barRight={
        <>
          <button className="btn btn-ghost" onClick={() => void q.refetch()} disabled={busy}>
            {t("重新体检", lang)}
          </button>
          <button className="btn btn-danger" onClick={() => void runFix()} disabled={busy}>
            {busy ? t("修复中…", lang) : t("执行修复", lang)} <span className="num">{repairRows.length.toLocaleString("zh-CN")}</span>
          </button>
        </>
      }
      statusLeft={
        <>
          <span>{t("预演模式 · 不会写盘")}</span>
          <span className="sep" />
          <span className="hide-sm">
            {live ? t("已体检 {n} 首 · 命中 {m}", { n: q.data?.scanned ?? 0, m: rows.length }) : t("尚未扫描")}
          </span>
        </>
      }
      statusRight={<Link className="link" to="/jobs">{t("任务中心 →")}</Link>}
    >

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">{t("检测结果", lang)}</div>
            {rows.length === 0 && !q.isLoading && (
              <div className="side-note" style={{ margin: "0 8px 6px" }}>{t("没有检测到编码问题；改了标签后可点右上「重新体检」。", lang)}</div>
            )}
            <div style={{ padding: "0 8px" }}>
              <div className="al-card">
                <div className="al-head">
                  <span className="al-num">
                    <span className="num">{rows.length.toLocaleString("zh-CN")}</span>
                    <span>/{(q.data?.scanned ?? 0).toLocaleString("zh-CN")}</span>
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
                    
                    {t("可自动修")} <span className="num">{repairRows.length.toLocaleString("zh-CN")}</span>
                  </span>
                  <span>
                    <i className="dot warn" />
                    
                    {t("待确认")} <span className="num">{ambiguous.toLocaleString("zh-CN")}</span>
                  </span>
                </div>
              </div>
              <div className="side-note" style={{ padding: "10px 0 0", margin: 0 }}>
                {live
                  ? `${t("已体检 {n} 首；歧义样本不会被自动修改。", lang).replace("{n}", String(q.data?.scanned ?? 0))}`
                  : t("歧义样本不会被自动修改。", lang)}
              </div>
            </div>

            <div className="side-divider" />
            <div className="side-title">{t("筛选")}</div>
            <Link className={`nav-item${filter === "all" ? " active" : ""}`} to="/encoding" onClick={(e) => { e.preventDefault(); setFilter("all"); }}>
              {t("全部", lang)}<span className="count num">{rows.length.toLocaleString("zh-CN")}</span>
            </Link>
            <Link className={`nav-item${filter === "repair" ? " active" : ""}`} to="/encoding" onClick={(e) => { e.preventDefault(); setFilter("repair"); }}>
              {t("高置信", lang)}<span className="count num">{repairRows.length.toLocaleString("zh-CN")}</span>
            </Link>
            <Link className={`nav-item warn${filter === "ambiguous" ? " active" : ""}`} to="/encoding" onClick={(e) => { e.preventDefault(); setFilter("ambiguous"); }}>
              {t("待确认", lang)}<span className="count num">{ambiguous.toLocaleString("zh-CN")}</span>
            </Link>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="report-head">
            <h1><span className="num">{rows.length.toLocaleString("zh-CN")}</span>  {t("个字段疑似编码错误")}</h1>
            <div className="meta">
              {msg ??
                t("按 GB18030 / BIG5 / Shift-JIS / cp1252 分别解码后打分；有歧义的不会自动改。", lang)}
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
              {t("将修改 {n} 条", lang).replace("{n}", repairRows.length.toLocaleString("zh-CN"))}
            </span>
            <span>{t("跳过 {n} 条（歧义）", lang).replace("{n}", ambiguous.toLocaleString("zh-CN"))}</span>
            <span className="spacer" />
            <span>{t("执行前自动为每个文件写快照，可整批回退", lang)}</span>
          </div>
        </main>

        <aside className="panel" style={{ overflow: "auto" }}>
          <div className="section-title" style={{ margin: "14px 12px 6px" }}>{t("安全规则", lang)}</div>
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

          <div className="section-title" style={{ margin: "16px 12px 6px" }}>{t("执行后", lang)}</div>
          <div style={{ padding: "0 12px" }}>
            <div className="kv"><span>{t("每首 1 条", lang)}</span><b>{t("每首 1 条", lang)}</b></div>
            <div className="kv"><span>{t("可回退")}</span><b style={{ color: "var(--success)" }}>{t("是")}</b></div>
            <div className="kv"><span>{t("预计耗时")}</span><b>{live ? t("随文件数增长") : "约 40 秒"}</b></div>
          </div>

          <div className="side-note" style={{ padding: "10px 12px 0", margin: 0 }}>
            
            {t("原始编码会写进历史，出问题可一键退回修复前。")}
          </div>
        </aside>
      </div>
    </AppShell>
  );
}