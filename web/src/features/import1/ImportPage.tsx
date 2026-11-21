import { Appbar } from "../../components/Appbar";
import { Statusbar } from "../../components/Statusbar";

const ROWS: [boolean, string, string, string, string][] = [
  [true, "OPTIMIZED/周杰伦/叶惠美/01.flac", "D:\\Music\\周杰伦\\叶惠美\\01.flac", "ok", "精确匹配"],
  [true, "OPTIMIZED/周杰伦/叶惠美/02.flac", "D:\\Music\\周杰伦\\叶惠美\\02.flac", "ok", "路径重映射"],
  [true, "王菲 - 寓言 - 01.flac", "D:\\Music\\王菲\\寓言\\01 寒武纪.flac", "wait", "字段匹配"],
  [false, "未知专辑/01.mp3", "—", "fail", "未匹配"],
  [true, "五月天/后青春的诗/01.flac", "D:\\Music\\五月天\\后青春期的诗\\01.flac", "wait", "冲突"],
  [true, "Radiohead/In Rainbows/01.flac", "D:\\Music\\Radiohead\\In Rainbows\\01.flac", "ok", "精确匹配"],
];

/** 导入（对照 design/import.html）。 */
export function ImportPage() {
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
          导入
        </div>
        <div className="spacer" />
        <button className="btn btn-ghost hide-mobile">取消</button>
        <button className="btn btn-primary">导入 2,180 首</button>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">步骤</div>
            <div className="wiz-step"><b>1</b><div><b>选择文件</b>music-library-20261121.csv</div></div>
            <div className="wiz-step"><b>2</b><div><b>识别</b>2,204 行 · 字段 13 列 · <a className="link" href="#/import/map" style={{ fontSize: "inherit", whiteSpace: "nowrap" }}>列映射</a></div></div>
            <div className="wiz-step on"><b>3</b><div><b>处理冲突</b>12 条需要决定</div></div>
            <div className="wiz-step"><b>4</b><div><b>完成</b>生成导入报告</div></div>
            <div className="side-divider" />
            <div className="side-title">来源</div>
            <div style={{ padding: "0 8px", fontSize: "var(--t-xs)", color: "var(--muted)", lineHeight: 1.8 }}>
              CSV · UTF-8 with BOM<br />
              导出于 2026-11-20 22:14<br />
              来自另一台机器
            </div>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="report-head">
            <h1>按路径重新关联</h1>
            <div className="meta">优先按 path_key 精确匹配，其次根重映射，再退到「标题+艺术家+专辑+时长」。</div>
          </div>

          <div style={{ flex: 1, overflow: "auto" }}>
            <div className="report-row head">
              <span></span><span>导入的数据</span><span></span><span>本地曲目</span><span>状态</span>
            </div>
            {ROWS.map(([checked, src, dst, cls, label]) => (
              <div className="report-row" key={src}>
                <span><span className={`checkbox${checked ? " on" : ""}`} /></span>
                <span className="p">{src}</span>
                <span className="arrow">→</span>
                <span className="p">{dst}</span>
                <span><span className={`badge ${cls}`}>{label}</span></span>
              </div>
            ))}
          </div>

          <div className="table-foot">
            <span>匹配 <b style={{ color: "var(--text)" }}>2,180</b></span>
            <span>冲突 12</span>
            <span>未匹配 12（会新建）</span>
            <span className="spacer" />
            <span>可导出本次导入报告</span>
          </div>
        </main>

        <aside className="panel" style={{ overflow: "auto" }}>
          <div className="section-title" style={{ margin: "14px 12px 8px" }}>本地已有值时</div>
          <div style={{ padding: "0 12px" }}>
            <div className="opt-row">
              <span className="opt-radio" />
              <div className="opt-body"><b>跳过</b><span>保留本地值，这一条不导入</span></div>
            </div>
            <div className="opt-row on">
              <span className="opt-radio" />
              <div className="opt-body"><b>仅填空</b><span>只补空字段，不覆盖已有值</span></div>
            </div>
            <div className="opt-row danger">
              <span className="opt-radio" />
              <div className="opt-body"><b>覆盖</b><span>覆盖本地值，需二次确认并生成版本</span></div>
            </div>
          </div>

          <div className="section-title" style={{ margin: "16px 12px 8px" }}>本次导入</div>
          <div style={{ padding: "0 12px" }}>
            <div className="al-card">
              <div className="al-head">
                <span className="al-num">2,180<span>/2,204</span></span>
                <span className="badge ok">将更新</span>
              </div>
              <div className="al-legend" style={{ marginTop: 8 }}>
                <span><i className="dot ok" />更新 2,180</span>
                <span><i className="dot none" />新建 12</span>
                <span><i className="dot warn" />跳过 12</span>
              </div>
            </div>
            <div className="kv" style={{ marginTop: 8 }}>
              <span>可回退</span>
              <b style={{ color: "var(--success)" }}>是（整批）</b>
            </div>
          </div>

          <div className="actions" style={{ padding: "0 12px", marginTop: 14 }}>
            <button className="btn btn-primary">执行导入</button>
            <button className="btn btn-ghost">只导入无冲突的</button>
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <>
            <span>预演 · 还没有写入</span>
            <span className="sep" />
            <span className="hide-sm">导入前自动备份数据库</span>
          </>
        }
        right={<a className="link" href="#/jobs">任务中心 →</a>}
      />
    </>
  );
}