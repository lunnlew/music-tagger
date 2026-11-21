import { Appbar } from "../../components/Appbar";
import { Statusbar } from "../../components/Statusbar";

const ROWS: [boolean, string, string, string, string, string][] = [
  [true, "01 以父之名.flac", "ÒÔ¸¸Ö®Ãû", "以父之名", "GB18030", "0.98"],
  [true, "02 懦夫.flac", "Å³·ò", "懦夫", "GB18030", "0.97"],
  [true, "05 东风破.flac", "¶«·çÆÆ", "东风破", "GB18030", "0.96"],
  [false, "09 爱情悬崖.flac", "·­Òë", "爱情悬崖", "GB18030", "0.91"],
  [false, "王菲 / 寓言 / 03.flac", "puzzlesΜ旅", "puzzles收藏", "BIG5", "0.88"],
  [false, "Céline Dion / 01.flac", "C閘ine Dion", "Céline Dion", "cp1252", "0.84"],
  [true, "五月天/后青春的诗/04.flac", "Ã÷Ìì", "明天", "GB18030", "0.99"],
];

const RULES: [string, string][] = [
  ["多编码打分", "GB18030 / BIG5 / Shift-JIS / cp1252 分别解码，取最高分"],
  ["歧义不写", "前两名分差 < 0.15 时保留原值，标为待确认"],
  ["西文保护", "已是合法 UTF-8 或含重音字母的标签不动"],
  ["整批可退", "记为一条 fix_encoding 版本，可一键退回"],
];

/** 编码修复（对照 design/encoding.html）。 */
export function EncodingPage() {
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
          编码修复
        </div>
        <span className="hide-mobile" style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>
          预演 · 尚未写入
        </span>
        <div className="spacer" />
        <button className="btn btn-ghost">导出报告</button>
        <button className="btn btn-primary">执行修复 268 首</button>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">检测结果</div>
            <div style={{ padding: "0 8px" }}>
              <div className="al-card">
                <div className="al-head">
                  <span className="al-num">
                    312<span>/2,204</span>
                  </span>
                  <span className="badge wait">疑似乱码</span>
                </div>
                <div className="det-bar">
                  <i className="ok" style={{ width: "86%" }} />
                  <i className="warn" style={{ width: "14%" }} />
                </div>
                <div className="al-legend">
                  <span>
                    <i className="dot ok" />
                    高置信 268
                  </span>
                  <span>
                    <i className="dot warn" />
                    待确认 44
                  </span>
                </div>
              </div>
              <div className="side-note" style={{ padding: "10px 0 0", margin: 0 }}>
                命中率 14%。歧义样本不会被自动修改。
              </div>
            </div>

            <div className="side-divider" />
            <div className="side-title">筛选</div>
            <a className="nav-item active" href="#/encoding" onClick={(e) => e.preventDefault()}>
              全部<span className="count">312</span>
            </a>
            <a className="nav-item" href="#/encoding" onClick={(e) => e.preventDefault()}>
              高置信<span className="count">268</span>
            </a>
            <a className="nav-item warn" href="#/encoding" onClick={(e) => e.preventDefault()}>
              待确认<span className="count">44</span>
            </a>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="report-head">
            <h1>312 个文件疑似编码错误</h1>
            <div className="meta">按 GB18030 / BIG5 / Shift-JIS / cp1252 分别解码后打分；有歧义的不会自动改。</div>
          </div>

          <div style={{ flex: 1, overflow: "auto" }}>
            <div className="enc-row head">
              <span></span><span>文件</span><span>当前值</span><span>修复后</span><span>编码</span>
              <span style={{ textAlign: "right" }}>置信度</span>
            </div>
            {ROWS.map(([checked, file, bad, good, enc, conf]) => (
              <div className="enc-row" key={file}>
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
              将修改 <b style={{ color: "var(--text)" }}>268</b> 首
            </span>
            <span>跳过 44 首（歧义）</span>
            <span className="spacer" />
            <span>执行前自动为每个文件写快照，可整批回退</span>
          </div>
        </main>

        <aside className="panel" style={{ overflow: "auto" }}>
          <div className="section-title" style={{ margin: "14px 12px 6px" }}>安全规则</div>
          <div style={{ padding: "0 12px" }}>
            {RULES.map(([b, s]) => (
              <div className="ru-item" key={b}>
                <span className="ru-ico">
                  <svg width={10} height={10} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={3.2} strokeLinecap="round" strokeLinejoin="round">
                    <path d="M5 12.5 10 17.5 19 7" />
                  </svg>
                </span>
                <div className="ru-body">
                  <b>{b}</b>
                  <span>{s}</span>
                </div>
              </div>
            ))}
          </div>

          <div className="section-title" style={{ margin: "16px 12px 6px" }}>执行后</div>
          <div style={{ padding: "0 12px" }}>
            <div className="kv"><span>生成版本</span><b>1 条（整批）</b></div>
            <div className="kv"><span>可回退</span><b style={{ color: "var(--success)" }}>是</b></div>
            <div className="kv"><span>预计耗时</span><b>约 40 秒</b></div>
          </div>

          <div className="side-note" style={{ padding: "10px 12px 0", margin: 0 }}>
            原始编码会写进历史，出问题可一键退回修复前。
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <>
            <span>预演模式 · 不会写盘</span>
            <span className="sep" />
            <span className="hide-sm">上次编码修复：3 天前 · 修改 1,908 首</span>
          </>
        }
        right={<a className="link" href="#/jobs">任务中心 →</a>}
      />
    </>
  );
}