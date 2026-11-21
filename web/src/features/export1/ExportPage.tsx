import { Appbar } from "../../components/Appbar";
import { Statusbar } from "../../components/Statusbar";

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
  return (
    <>
      <Appbar>
        <a className="btn btn-ghost" href="#/settings-library" style={{ textDecoration: "none" }}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
            <path d="m14 6-6 6 6 6" />
          </svg>
          设置
        </a>
        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>
          导出
        </div>
        <div className="spacer" />
        <button className="btn btn-primary">导出 12,480 首</button>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">步骤</div>
            <div className="wiz-step on"><b>1</b><div><b>选择格式</b>CSV / JSON / M3U8 / .mtlib</div></div>
            <div className="wiz-step"><b>2</b><div><b>选择字段</b>只对 CSV / JSON 生效</div></div>
            <div className="wiz-step"><b>3</b><div><b>完成</b>生成文件并打开目录</div></div>
            <div className="side-divider" />
            <div className="side-title">保存到</div>
            <div style={{ padding: "0 8px" }}>
              <div className="field mono" style={{ height: 32 }}>
                <input value="C:\\Users\\me\\Downloads" aria-label="保存目录" readOnly />
              </div>
              <button className="btn btn-ghost" style={{ width: "100%", justifyContent: "center", marginTop: 8 }}>
                浏览…
              </button>
            </div>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column", overflow: "auto" }}>
          <div className="report-head">
            <h1>选择导出格式</h1>
            <div className="meta">给人看的用 CSV，给程序用的用 JSON，换机用 .mtlib。</div>
          </div>

          <div style={{ padding: "12px 16px" }}>
            <div className="fmt">
              {FMTS.map(([ico, name, desc, on]) => (
                <div className={`rcard${on ? " on" : ""}`} key={name}>
                  <span className="fmt-ico">{ico}</span>
                  <div>
                    <b>{name}</b>
                    <span dangerouslySetInnerHTML={{ __html: desc }} />
                  </div>
                </div>
              ))}
            </div>
          </div>

          <div className="section-title" style={{ margin: "4px 16px 8px" }}>字段（已选 8 / 13）</div>
          <div className="field-pick" style={{ padding: "0 16px" }}>
            {FIELDS.map(([f, on]) => (
              <span className={`chip${on ? "" : " off"}`} key={f}>
                {f} {on ? "✓" : ""}
              </span>
            ))}
            <span className="chip">+ 自定义</span>
          </div>

          <div className="table-foot" style={{ marginTop: "auto" }}>
            <span>导出 13 列 × 12,480 行</span>
            <span className="spacer" />
            <span>CSV 会用 UTF-8 with BOM，Excel 打开不乱码</span>
          </div>
        </main>

        <aside className="panel" style={{ overflow: "auto" }}>
          <div className="section-title" style={{ margin: "14px 12px 8px" }}>范围</div>
          <div style={{ padding: "0 12px" }}>
            <div className="opt-row on">
              <span className="opt-radio" />
              <div className="opt-body"><b>当前库全部</b><span>12,480 首</span></div>
            </div>
            <div className="opt-row">
              <span className="opt-radio" />
              <div className="opt-body"><b>当前筛选结果</b><span>未匹配 1,204 首</span></div>
            </div>
            <div className="opt-row">
              <span className="opt-radio" />
              <div className="opt-body"><b>选中的专辑</b><span>已选 3 张 / 34 首</span></div>
            </div>
          </div>

          <div className="section-title" style={{ margin: "14px 12px 6px" }}>汇总</div>
          <div style={{ padding: "0 12px" }}>
            <div className="kv"><span>行数</span><b>12,480</b></div>
            <div className="kv"><span>预计大小</span><b>约 2.1 MB</b></div>
            <div className="kv"><span>文件名</span><b style={{ fontFamily: "var(--mono)", fontSize: "var(--t-xs)" }}>music-tagger-export-20261121.csv</b></div>
          </div>

          <div className="actions" style={{ padding: "0 12px", marginTop: 14 }}>
            <button className="btn btn-primary">导出</button>
            <button className="btn btn-ghost">先预览前 20 行</button>
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <>
            <span>导出不会修改任何音乐文件</span>
            <span className="sep" />
            <span className="hide-sm">文件写入后自动打开所在目录</span>
          </>
        }
        right={<a className="link" href="#/import">导入 →</a>}
      />
    </>
  );
}