import { useMemo, useRef, useState } from "react";
import { Appbar } from "../../components/Appbar";
import { SmartBack } from "../../components/SmartBack";
import { t, useLang } from "../../i18n";
import { Statusbar } from "../../components/Statusbar";
import { useTransientMessage } from "../../components/useTransientMessage";
import { ApiError, importApi, type ImportPlan } from "../../api/client";
import { confirmDialog } from "../../components/Dialog";

const ALIASES: Record<string, string> = {
  path: "path",
  file: "path",
  "文件": "path",
  "路径": "path",
  title: "title",
  name: "title",
  "标题": "title",
  "歌曲": "title",
  artist: "artist",
  "艺术家": "artist",
  "歌手": "artist",
  album: "album",
  "专辑": "album",
  album_artist: "album_artist",
  "专辑艺术家": "album_artist",
  year: "year",
  "年份": "year",
  date: "year",
  track_no: "track_no",
  track: "track_no",
  "轨号": "track_no",
  genre: "genre",
  "流派": "genre",
};

const TARGETS = ["__skip", "path", "title", "artist", "album", "album_artist", "year", "track_no", "genre"];

/** 导入（真实 /api/import/plan → /api/import/apply）。 */
export function ImportPage() {
  const lang = useLang();
  const fileRef = useRef<HTMLInputElement>(null);
  const [fileName, setFileName] = useState<string | null>(null);
  const [content, setContent] = useState("");
  const [map, setMap] = useState<Record<string, string>>({});
  const [conflict, setConflict] = useState<"fill" | "skip" | "overwrite">("fill");
  const [plan, setPlan] = useState<ImportPlan | null>(null);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useTransientMessage(6000);

  const header = useMemo(() => {
    const first = content.trim().split(/\r?\n/)[0];
    return first ? first.split(",").map((h) => h.replace(/^\uFEFF/, "").trim()) : [];
  }, [content]);

  const pick = async (f: File | null) => {
    if (!f) return;
    setFileName(f.name);
    const text = await f.text();
    setContent(text);
    const heads = text.trim().split(/\r?\n/)[0]?.split(",").map((h) => h.replace(/^\uFEFF/, "").trim()) ?? [];
    const next: Record<string, string> = {};
    for (const h of heads) next[h] = ALIASES[h.toLowerCase()] ?? ALIASES[h] ?? "__skip";
    setMap(next);
    setPlan(null);
  };

  const autoMap = () => {
    const next: Record<string, string> = {};
    for (const h of header) next[h] = map[h] ?? ALIASES[h.toLowerCase()] ?? ALIASES[h] ?? "__skip";
    setMap(next);
    return next;
  };

  const runPlan = async () => {
    if (!content.trim()) {
      setMsg("先选择 CSV 文件或粘贴内容");
      return;
    }
    setBusy(true);
    try {
      const m = autoMap();
      const p = await importApi.plan(content, m, conflict);
      setPlan(p);
      setMsg(`预演完成：更新 ${p.update} 行 · 新建 ${p.create} 行 · 跳过 ${p.skip} 行`);
    } catch (e) {
      setMsg(e instanceof ApiError ? `预演失败：HTTP ${e.status}` : "预演失败：后端不可达");
    } finally {
      setBusy(false);
    }
  };

  const runApply = async () => {
    if (!plan) {
      setMsg("先预演再执行");
      return;
    }
    const go = await confirmDialog({
      title: `执行导入：更新 ${plan.update} 行？`,
      body: `会写入文件并生成版本记录，可整批回退。\n新建 ${plan.create} 行、跳过 ${plan.skip} 行。`,
      okText: "开始写入",
    });
    if (!go) return;
    setBusy(true);
    try {
      const r = await importApi.apply(content, map, conflict);
      setMsg(`导入完成：更新 ${r.updated} · 跳过 ${r.skipped} · 失败 ${r.failed}`);
      if (r.errors.length) setMsg(`导入完成：更新 ${r.updated}，失败 ${r.failed}；首个错误：${r.errors[0]}`);
    } catch (e) {
      setMsg(
        e instanceof ApiError
          ? `执行失败：HTTP ${e.status}${e.status === 403 ? "（只读模式不允许写入）" : ""}`
          : "执行失败：后端不可达",
      );
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <Appbar>
        <SmartBack />
        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>{t("title.import", lang)}</div>
        <div className="spacer" />
        <button className="btn btn-ghost" onClick={() => { setContent(""); setPlan(null); setFileName(null); }}>
          
          {t("取消")}
        </button>
        <button className="btn btn-primary" onClick={() => void runApply()} disabled={busy || !plan}>
          {busy ? t("imp.processing", lang) : plan ? t("imp.runRows", lang).replace("{n}", String(plan.update)) : t("imp.run", lang)}
        </button>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">{t("imp.pick", lang)}</div>
            <div style={{ padding: "0 8px" }}>
              <input
                ref={fileRef}
                type="file"
                accept=".csv,text/csv,text/plain"
                style={{ display: "none" }}
                onChange={(e) => void pick(e.target.files?.[0] ?? null)}
              />
              <button className="btn btn-ghost" style={{ width: "100%", justifyContent: "center" }} onClick={() => fileRef.current?.click()}>
                {t("imp.browse", lang)}
              </button>
              <div className="side-note" style={{ padding: "8px 0 0", margin: 0 }}>
                {fileName ? `${t("imp.chosen", lang)}${fileName}` : t("imp.pasteHint", lang)}
              </div>
            </div>

            <div className="side-divider" />
            <div className="side-title">{t("imp.policy", lang)}</div>
            <div style={{ padding: "0 8px" }}>
              {([
                ["fill", t("imp.fill", lang)],
                ["skip", t("imp.skip", lang)],
                ["overwrite", t("imp.overwrite", lang)],
              ] as const).map(([k, label]) => (
                <button
                  key={k}
                  className={`nav-item${conflict === k ? " active" : ""}`}
                  style={{ width: "100%", border: 0, background: "none", textAlign: "left" }}
                  onClick={() => { setConflict(k); setPlan(null); }}
                >
                  {label}
                </button>
              ))}
            </div>

            <div className="side-divider" />
            <div className="side-title">{t("imp.mapping", lang)}</div>
            <div style={{ padding: "0 8px" }}>
              {header.length === 0 && <div className="side-note" style={{ margin: 0 }}>{t("imp.noColumns", lang)}</div>}
              {header.map((h) => (
                <div key={h} style={{ display: "flex", alignItems: "center", gap: 6, marginBottom: 6 }}>
                  <span style={{ flex: 1, fontSize: "var(--t-xs)", color: "var(--muted)" }}>{h}</span>
                  <select
                    className="chip"
                    style={{ maxWidth: 110 }}
                    value={map[h] ?? "__skip"}
                    onChange={(e) => { setMap((m) => ({ ...m, [h]: e.target.value })); setPlan(null); }}
                  >
                    {TARGETS.map((v) => (
                      <option key={v} value={v}>{v === "__skip" ? t("imp.ignore", lang) : v}</option>
                    ))}
                  </select>
                </div>
              ))}
            </div>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="report-head">
            <h1>{plan ? `预演：更新 ${plan.update} · 新建 ${plan.create} · 跳过 ${plan.skip}` : t("imp.pasteOrPick", lang)}</h1>
            <div className="meta">{msg ?? t("imp.autoHint", lang)}</div>
          </div>

          <div style={{ padding: "0 16px 8px" }}>
            <textarea
              value={content}
              onChange={(e) => { setContent(e.target.value); setPlan(null); }}
              placeholder={"path,title,artist,album,year\nmusic/01.flac,冲开一切,Beyond,黄家驹原作精选集,2005"}
              style={{ width: "100%", minHeight: 90, fontFamily: "var(--mono)", fontSize: "var(--t-xs)", padding: 8, borderRadius: 8, border: "1px solid var(--line)" }}
            />
            <div style={{ display: "flex", gap: 8, marginTop: 8 }}>
              <button className="btn btn-primary" onClick={() => void runPlan()} disabled={busy}>
                
                {t("预演前 200 行")}
              </button>
              <button className="btn btn-ghost" onClick={() => void runApply()} disabled={busy || !plan}>
                
                {t("执行导入")}
              </button>
            </div>
          </div>

          <div style={{ flex: 1, overflow: "auto", borderTop: "1px solid var(--line)" }}>
            <div className="align-head">
              <span>{t("CSV 路径")}</span><span>{t("本地路径")}</span><span></span><span>{t("匹配")}</span><span>{t("动作")}</span><span>{t("字段")}</span>
            </div>
            {(plan?.rows ?? []).slice(0, 200).map((r, i) => (
              <div className="align-row" key={`${r.csv_path}-${i}`}>
                <span className="t" style={{ fontSize: "var(--t-xs)" }}>{r.csv_path}</span>
                <span className="n" style={{ fontSize: "var(--t-xs)" }}>{r.local_path ?? "—"}</span>
                <span className="arrow" />
                <span><span className="badge wait">{r.matched}</span></span>
                <span>
                  <span className={`badge ${r.action === "update" ? "ok" : r.action === "create" ? "wait" : "none"}`}>{r.action}</span>
                </span>
                <span style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>{r.fields.join(", ")}</span>
              </div>
            ))}
            {!plan && (
              <div className="align-row">
                <span className="t">—</span><span className="n">—</span><span className="arrow" />
                <span><span className="badge none">{t("无计划")}</span></span><span>—</span><span>—</span>
              </div>
            )}
          </div>

          <div className="table-foot">
            <span>{t("更新")} {plan?.update ?? 0}  {t("行")}</span>
            <span>{t("新建")} {plan?.create ?? 0} 行（暂不落库）</span>
            <span className="spacer" />
            <span>{t("imp.footerHint", lang)}</span>
          </div>
        </main>

        <aside className="panel">
          <div className="section-title" style={{ margin: "14px 12px 6px" }}>{t("imp.note", lang)}</div>
          <div className="side-note" style={{ margin: "0 12px" }}>
            
            {t("预演只读：不会写库或写文件。执行导入只更新已命中的曲目（path 或 标题+艺术家+专辑 匹配）， 新建条目需要文件存在校验，暂不创建。")}
          </div>
          <div style={{ padding: "10px 12px 0" }}>
            <div className="kv"><span>{t("imp.update", lang)}</span><b>{plan?.update ?? "—"}</b></div>
            <div className="kv"><span>{t("imp.create", lang)}</span><b>{plan?.create ?? "—"}</b></div>
            <div className="kv"><span>{t("imp.skipCount", lang)}</span><b>{plan?.skip ?? "—"}</b></div>
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <>
            <span>{t("导入 · 真实 CSV 解析")}</span>
            <span className="sep" />
            <span className="hide-sm">{t("预演不落库；执行会写文件并生成版本")}</span>
          </>
        }
        right={<a className="link" href="/library">{t("回曲库 →")}</a>}
      />
    </>
  );
}