import { useState } from "react";
import { useLibrary } from "../../state/library";
import { AppShell } from "../../components/AppShell";
import { t, useLang } from "../../i18n";
import { exportApi } from "../../api/client";
import { fieldSelectionApplies } from "./exportFieldScope";

const FMTS: [string, string, string][] = [
  ["CSV", "CSV", "给人看的表格、Excel 编辑（有损：多值合并）"],
  ["JSON", "JSON", "给程序用的脚本处理、备份（无损：保留全部字段）"],
  ["M3U", "M3U8 歌单", "播放器导入（只有顺序与路径）"],
  ["LIB", ".mtlib 库迁移", "换机用（策略 + 根目录 + 歌单）"],
];

/**
 * #901：这份清单必须与后端 `crates/mt-server/src/io.rs` 的 `CSV_FIELDS` 逐项一致
 * —— 后端按这些键校验（未知键 400），也按这个顺序归一列序。
 * 以前这里还有 `isrc` / `mbid` 两个 chip：它们不在 CSV_FIELDS 里，勾了也不会有任何效果
 * （这次修的就是「勾选是摆设」），所以随本单一起拿掉，而不是留一个必然 400 的勾选框。
 */
const FIELDS: [string, boolean][] = [
  ["path", true], ["title", true], ["artist", true], ["album", true], ["album_artist", true],
  ["track", true], ["disc", true], ["year", true], ["genre", false], ["duration_ms", false],
];

/** 只有 CSV 会按勾选裁剪列；JSON / M3U8 / mtlib 恒导出自己的全集。 */
const csvFieldsOf = (fields: [string, boolean][]): string[] =>
  fields.filter(([, on]) => on).map(([f]) => f);

/** 导出（/export 路由与逻辑保留；本轮只统一外壳为 AppShell + 状态栏）。 */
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
      const n = await exportApi.download(
        key === "csv" ? "csv" : key === "json" ? "json" : key === "m3u" ? "m3u8" : "mtlib",
        `music-shelf.${ext}`,
        key === "csv" ? csvFieldsOf(fields) : undefined,
      );
      setMsg(t("已请求导出：{n} 字节", { n: n.toLocaleString() }, lang));
    } catch {
      setMsg(t("导出失败（后端未启动或未登录）—浏览器开发模式下可忽略", lang));
    } finally {
      setBusy(false);
    }
  };

  const preview = async () => {
    try {
      const key = fmt.toLowerCase();
      const text = await exportApi.fetchText(
        key === "lib" ? "mtlib" : key === "m3u" ? "m3u8" : key,
        key === "csv" ? csvFieldsOf(fields) : undefined,
      );
      const head = text.split(/\r?\n/).slice(0, 20).join("\n");
      setMsg(`${t("预览前 20 行", lang)}：\n${head || t("（空）", lang)}`);
    } catch {
      setMsg(`${t("预览失败", lang)}：${t("后端不可达或未登录", lang)}`);
    }
  };

  const picked = fields.filter(([, on]) => on).length;
  // #901：一行都没勾时不下发一个必然 400 的请求，直接把按钮禁掉。
  const noCsvColumn = fmt === "CSV" && picked === 0;
  // #957 / R78：列勾选只对 CSV 生效；JSON / M3U8 / .mtlib 恒导出各自全集。
  const applies = fieldSelectionApplies(fmt);

  return (
    <AppShell
      statusLeft={
        <>
          <span>{t("导出不会修改任何音乐文件", lang)}</span>
          <span className="sep" />
          <span>
            {applies
              ? t("导出 {cols} 列 × {rows} 行", { cols: picked, rows: total.toLocaleString() }, lang)
              : t("导出全部字段 × {rows} 行", { rows: total.toLocaleString() }, lang)}
          </span>
        </>
      }
    >
      {/* #486 验收 3：无视觉页标题的屏补只给读屏的 h1。 */}
      <h1 className="visually-hidden">{t("导出", lang)}</h1>
      {/* 操作行 */}
      <div className="ops">
        <span className="label">{t("导出", lang)}</span>
        <span className="range">
          {t("当前库", lang)} <b>{current.name}</b> · <b>{total.toLocaleString()}</b> {t("首", lang)}
        </span>
        <span className="spacer" />
        <button
          className="btn"
          data-testid="export-preview"
          onClick={() => void preview()}
          disabled={noCsvColumn}
        >
          {t("先预览前 20 行", lang)}
        </button>
        <button
          className="btn btn-primary"
          data-testid="export-download"
          onClick={() => void run()}
          disabled={busy || noCsvColumn}
        >
          {busy ? t("写入中…", lang) : t("导出", lang)}
        </button>
      </div>

      <div className="s6-body">
        {msg && (
          <div className="warnbar" data-testid="export-msg">
            <span style={{ whiteSpace: "pre-wrap", overflow: "hidden", textOverflow: "ellipsis" }}>{msg}</span>
          </div>
        )}

        <div className="s6-cols ex-cols">
          {/* 左：保存位置（步骤说明去掉：导入页已经没有左侧步骤列，
              两页保持同一种结构；当前在哪一步由页面标题说明） */}
          <aside className="tr-left">
            <div className="rail-title">{t("保存到", lang)}</div>
            <div className="scard">
              <div className="srow">
                <span className="sk">{t("位置", lang)}</span>
                <span className="sv sm mono" title={t("由浏览器下载设置决定", lang)}>
                  {t("浏览器下载目录", lang)}
                </span>
              </div>
              <div className="srow">
                <span className="sk">{t("文件名", lang)}</span>
                <span className="sv sm mono" title="music-shelf.csv">music-shelf.*</span>
              </div>
            </div>
            <p className="wnote">{t("保存位置由浏览器的下载设置决定；服务端只负责生成内容。", lang)}</p>
          </aside>

          {/* 中：格式卡 + 字段 */}
          <section className="ex-pane">
            <div className="ph">
              <span className="pt">{t("选择导出格式", lang)}</span>
              <span className="pm">{t("给人看的用 CSV，给程序用的用 JSON，换机用 .mtlib。", lang)}</span>
            </div>
            <div className="fmt-grid">
              {FMTS.map(([key, name, desc]) => (
                <div
                  data-testid={`export-format-${key}`}
                  className={`fmt-card${fmt === key ? " on" : ""}`}
                  key={key}
                  role="button"
                  tabIndex={0}
                  onClick={() => setFmt(key)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") setFmt(key);
                  }}
                >
                  <span className="fmt-ico">{key}</span>
                  <div style={{ minWidth: 0 }}>
                    <div className="ft">{t(name, lang)}</div>
                    <div className="fd">{t(desc, lang)}</div>
                  </div>
                </div>
              ))}
            </div>

            <div className="ph2">
              <span className="pt">{t("导出字段", lang)}</span>
              <span className="pm num" data-testid="export-picked">
                {applies ? (
                  <>
                    {t("已选 {n} / {m}", { n: picked, m: fields.length }, lang)} ·{" "}
                    {t("只对 CSV 生效", lang)}
                  </>
                ) : (
                  t("当前格式导出全部字段（列勾选只影响 CSV）", lang)
                )}
              </span>
            </div>
            <div style={{ display: "flex", flexWrap: "wrap", gap: "var(--s2)" }}>
              {fields.map(([f, on], i) => (
                <button
                  key={f}
                  type="button"
                  data-testid={`export-field-${f}`}
                  className={`chip${on ? " active" : " off"}`}
                  disabled={!applies}
                  title={!applies ? t("当前格式导出全部字段（列勾选只影响 CSV）", lang) : undefined}
                  onClick={() => setFields((prev) => prev.map((x, j) => (j === i ? [x[0], !x[1]] as [string, boolean] : x)))}
                >
                  {f} {on ? "✓" : ""}
                </button>
              ))}
            </div>
          </section>

          {/* 右：范围 + 汇总 */}
          <aside className="ex-side">
            <div className="rail-title">{t("范围", lang)}</div>
            <div className="scard">
              <div className="srow">
                <span className="sk">{t("当前库全部", lang)}</span>
                <span className="sv num">{total.toLocaleString()}</span>
              </div>
            </div>
            <div className="rail-title">{t("汇总", lang)}</div>
            <div className="scard">
              <div className="srow">
                <span className="sk">{t("行数", lang)}</span>
                <span className="sv num">{total.toLocaleString()}</span>
              </div>
              <div className="srow">
                <span className="sk">{t("预计大小", lang)}</span>
                <span className="sv sm muted">{t("导出时由后端计算", lang)}</span>
              </div>
            </div>
          </aside>
        </div>
      </div>
    </AppShell>
  );
}
