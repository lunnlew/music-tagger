import { useState } from "react";
import { useLibrary } from "../../state/library";
import { Appbar } from "../../components/Appbar";
import { t, useLang } from "../../i18n";
import { Statusbar } from "../../components/Statusbar";
import { exportApi } from "../../api/client";

const FMTS: [string, string, string, boolean][] = [
  ["CSV", "CSV", "表格查看、Excel 编辑<br />有损：多值合并", true],
  ["JSON", "JSON", "脚本处理、备份<br />无损：保留全部字段", false],
  ["M3U", "M3U8 歌单", "播放器导入<br />只有顺序与路径", false],
  ["LIB", ".mtlib 库迁移", "换机用<br />策略 + 根 + 歌单", false],
];

const FIELDS: [string, boolean][] = [
  ["path", true], ["title", true], ["artist", true], ["album", true], ["album_artist", true],
  ["track", true], ["disc", true], ["year", true], ["genre", false], ["duration_ms", false],
  ["isrc", false], ["mbid", false],
];

/** 导出（对照 design/export.html）。 */
export function ExportPage() {
  const lang = useLang();
  const { current } = useLibrary();
  const total = current.trackCount;
  const [fmt, setFmt] = useState("CSV");
  const [fields, setFields] = useState<[string, boolean][]>(FIELDS);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);
  const run = async () => {
    const key = fmt.toLowerCase();
    const ext = key === "lib" ? "mtlib" : key;
    setBusy(true);
    try {
      const n = await exportApi.download(key === "csv" ? "csv" : key === "json" ? "json" : key === "m3u" ? "m3u8" : "mtlib", `music-shelf.${ext}`);
      setMsg(`已请求导出：${n.toLocaleString()} 字节`);
    } catch {
      setMsg("导出失败（后端未启动或未登录）—浏览器开发模式下可忽略");
    } finally {
      setBusy(false);
    }
  };
  return (
    <>
      <Appbar>
        <a className="btn btn-ghost" href="/settings-library" style={{ textDecoration: "none" }}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
            <path d="m14 6-6 6 6 6" />
          </svg>
          
          {t("设置")}
        </a>
        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>{t("title.export", lang)}</div>
        <div className="spacer" />
        <button className="btn btn-primary" onClick={run} disabled={busy}>
          {busy ? t("act.saving", lang) : `${t("act.export", lang)} ${total.toLocaleString()} ${t("exp.tracks", lang)}`}
        </button>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">{t("步骤")}</div>
            <div className="wiz-step on"><b>1</b><div><b>{t("选择格式")}</b>CSV / JSON / M3U8 / .mtlib</div></div>
            <div className="wiz-step"><b>2</b><div><b>{t("选择字段")}</b>{t("只对 CSV / JSON 生效")}</div></div>
            <div className="wiz-step"><b>3</b><div><b>{t("完成")}</b>{t("生成文件并打开目录")}</div></div>
            <div className="side-divider" />
            <div className="side-title">{t("exp.saveTo", lang)}</div>
            <div style={{ padding: "0 8px" }}>
              <div className="field mono" style={{ height: 32 }}>
                <input value="C:\\Users\\me\\Downloads" aria-label="保存目录" readOnly />
              </div>
              <button
                className="btn btn-ghost"
                style={{ width: "100%", justifyContent: "center", marginTop: 8 }}
                onClick={() => setMsg("保存位置由浏览器下载设置决定；服务端只负责生成内容")}
              >
                {t("exp.browse", lang)}
              </button>
            </div>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column", overflow: "auto" }}>
          <div className="report-head">
            <h1>{t("选择导出格式")}</h1>
            <div className="meta">{t("给人看的用 CSV，给程序用的用 JSON，换机用 .mtlib。")}</div>
            {msg && <div className="meta" style={{ marginTop: 6, color: "var(--text)" }}>{msg}</div>}
          </div>

          <div style={{ padding: "12px 16px" }}>
            <div className="fmt">
              {FMTS.map(([ico, name, desc]) => (
                <div
                  className={`rcard${fmt === ico ? " on" : ""}`}
                  key={name}
                  onClick={() => setFmt(ico)}
                  role="button"
                  tabIndex={0}
                >
                  <span className="fmt-ico">{ico}</span>
                  <div>
                    <b>{name}</b>
                    <span dangerouslySetInnerHTML={{ __html: desc }} />
                  </div>
                </div>
              ))}
            </div>
          </div>

          <div className="section-title" style={{ margin: "4px 16px 8px" }}>{t("字段（已选 8 / 13）")}</div>
          <div className="field-pick" style={{ padding: "0 16px" }}>
            {fields.map(([f, on], i) => (
              <span
                  className={`chip${on ? "" : " off"}`}
                  key={f}
                  role="button"
                  onClick={() =>
                    setFields((prev) => prev.map((x, j) => (j === i ? [x[0], !x[1]] as [string, boolean] : x)))
                  }
                  style={{ cursor: "pointer" }}
                >
                {f} {on ? "✓" : ""}
              </span>
            ))}
            <span className="chip">{t("+ 自定义")}</span>
          </div>

          <div className="table-foot" style={{ marginTop: "auto" }}>
            <span>{t("导出")} {FIELDS.filter(([, on]) => on).length}  {t("列 ×")} {total.toLocaleString()}  {t("行")}</span>
            <span className="spacer" />
            <span>{t("CSV 会用 UTF-8 with BOM，Excel 打开不乱码")}</span>
          </div>
        </main>

        <aside className="panel" style={{ overflow: "auto" }}>
          <div className="section-title" style={{ margin: "14px 12px 8px" }}>{t("exp.range", lang)}</div>
          <div style={{ padding: "0 12px" }}>
            <div className="opt-row on">
              <span className="opt-radio" />
              <div className="opt-body"><b>{t("exp.allInLib", lang)}</b><span>{total.toLocaleString()}  {t("首")}</span></div>
            </div>
            <div className="opt-row">
              <span className="opt-radio" />
              <div className="opt-body"><b>{t("exp.filtered", lang)}</b><span>—</span></div>
            </div>
            <div className="opt-row">
              <span className="opt-radio" />
              <div className="opt-body"><b>{t("exp.selectedAlbums", lang)}</b><span>—</span></div>
            </div>
          </div>

          <div className="section-title" style={{ margin: "14px 12px 6px" }}>{t("exp.summary", lang)}</div>
          <div style={{ padding: "0 12px" }}>
            <div className="kv"><span>{t("exp.rows", lang)}</span><b>{total.toLocaleString()}</b></div>
            <div className="kv"><span>{t("exp.size", lang)}</span><b>{t("exp.computed", lang)}</b></div>
            <div className="kv"><span>{t("exp.fileName", lang)}</span><b style={{ fontFamily: "var(--mono)", fontSize: "var(--t-xs)" }}>music-tagger-export-20261121.csv</b></div>
          </div>

          <div className="actions" style={{ padding: "0 12px", marginTop: 14 }}>
            <button className="btn btn-primary" onClick={() => void run()} disabled={busy}>
              {t("act.export", lang)}
            </button>
            <button
              className="btn btn-ghost"
              onClick={async () => {
                try {
                  const key = fmt.toLowerCase();
                  const text = await exportApi.fetchText(key === "lib" ? "mtlib" : key === "m3u" ? "m3u8" : key);
                  const head = text.split(/\r?\n/).slice(0, 20).join("\n");
                  setMsg(`预览前 20 行：\n${head || "（空）"}`);
                } catch {
                  setMsg("预览失败：后端不可达或未登录");
                }
              }}
            >
              {t("exp.preview", lang)}
            </button>
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <>
            <span>{t("导出不会修改任何音乐文件")}</span>
            <span className="sep" />
            <span className="hide-sm">{t("文件写入后自动打开所在目录")}</span>
          </>
        }
        right={<a className="link" href="/import">{t("导入 →")}</a>}
      />
    </>
  );
}