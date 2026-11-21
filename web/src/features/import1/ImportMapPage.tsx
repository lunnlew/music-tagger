import { Appbar } from "../../components/Appbar";
import { Statusbar } from "../../components/Statusbar";

const MAP: [string, string, boolean][] = [
  ["name · 晴天, 懦夫, …", "标题", true],
  ["artist · 周杰伦, 周杰伦, …", "艺术家", true],
  ["album · 叶惠美, 叶惠美, …", "专辑", true],
  ["year · 2003, 2003, …", "年份", true],
  ["track · 1, 2, …", "轨号", true],
  ["cover_url · https://…, …", "不导入", false],
];

const PREVIEW = ["晴天 / 懦夫", "周杰伦 / 周杰伦", "叶惠美 / 叶惠美", "2003 / 2003", "1 / 2", "—"];

/** 列映射（对照 design/import-map.html）。 */
export function ImportMapPage() {
  return (
    <>
      <Appbar>
        <a className="btn btn-ghost" href="#/import" style={{ textDecoration: "none" }}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
            <path d="m14 6-6 6 6 6" />
          </svg>
          导入
        </a>
        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>
          列映射
        </div>
        <span className="hide-mobile" style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>
          music-library-20261121.csv
        </span>
        <div className="spacer" />
        <button className="btn btn-ghost hide-mobile">返回</button>
        <a className="btn btn-primary" href="#/import" style={{ textDecoration: "none" }}>
          识别 2,204 行 →
        </a>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">步骤</div>
            <div className="wiz-step"><b>1</b><div><b>选择文件</b>music-library-20261121.csv</div></div>
            <div className="wiz-step on"><b>2</b><div><b>列映射</b>把 CSV 的列对应到字段</div></div>
            <div className="wiz-step"><b>3</b><div><b>冲突</b>12 条需要决定</div></div>
            <div className="wiz-step"><b>4</b><div><b>完成</b>生成导入报告</div></div>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="report-head">
            <h1>把 6 列对应到字段</h1>
            <div className="meta">识别不上的列可以设为「不导入」；右侧能看到前两行示例。</div>
          </div>

          <div style={{ flex: 1, overflow: "auto" }}>
            <div className="map-head">
              <span>CSV 列（示例值）</span><span>映射为</span><span>预览</span>
            </div>
            {MAP.map(([col, field, mapped], i) => (
              <div className="map-row" key={col}>
                <span className="c1">{col}</span>
                <span className="sel" style={mapped ? undefined : { color: "var(--muted)" }}>
                  {field} ▾
                </span>
                <span className="c3">{PREVIEW[i]}</span>
              </div>
            ))}
          </div>

          <div className="table-foot">
            <span>5 列已映射 · 1 列不导入</span>
            <span className="spacer" />
            <span>映射关系会记住，下次同格式直接套用</span>
          </div>
        </main>

        <aside className="panel" style={{ overflow: "auto" }}>
          <div className="section-title" style={{ margin: "14px 12px 8px" }}>解析选项</div>
          <div style={{ padding: "0 12px" }}>
            <div className="edit-row" style={{ gridTemplateColumns: "1fr auto" }}>
              <span className="k">编码</span><span className="sel">UTF-8 ▾</span>
            </div>
            <div className="edit-row" style={{ gridTemplateColumns: "1fr auto" }}>
              <span className="k">分隔符</span><span className="sel">逗号 ▾</span>
            </div>
            <div className="edit-row" style={{ gridTemplateColumns: "1fr auto" }}>
              <span className="k">首行是表头</span><span className="switch on" />
            </div>
          </div>

          <div className="section-title" style={{ margin: "14px 12px 6px" }}>样本（前 2 行）</div>
          <div
            className="side-note"
            style={{
              fontFamily: "var(--mono)",
              fontSize: "var(--t-xs)",
              lineHeight: 1.9,
              color: "var(--muted)",
              background: "rgba(255,255,255,.6)",
              border: "1px solid var(--line)",
              borderRadius: 10,
              margin: "0 12px",
              padding: "10px 12px",
            }}
          >
            name,artist,album,year,track,cover_url<br />
            晴天,周杰伦,叶惠美,2003,1,https://…<br />
            懦夫,周杰伦,叶惠美,2003,2,https://…
          </div>

          <div className="actions" style={{ padding: "0 12px", marginTop: 14 }}>
            <a className="btn btn-primary" href="#/import" style={{ textDecoration: "none" }}>继续 →</a>
          </div>
        </aside>
      </div>

      <Statusbar
        left={<span>第 2 步 / 共 4 步</span>}
        right={<a className="link" href="#/import">返回导入 →</a>}
      />
    </>
  );
}