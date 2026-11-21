import { Appbar } from "../../components/Appbar";
import { Statusbar } from "../../components/Statusbar";

const ROWS: [string, string, string, string, string, string][] = [
  ["01 以父之名", "5:42", "以父之名", "5:42", "ok", "已对齐"],
  ["02 懦夫", "3:28", "懦夫", "3:28", "ok", "已对齐"],
  ["03 晴天", "4:29", "晴天", "4:20", "wait", "差 9s"],
  ["04 三年二班", "4:40", "三年二班", "4:40", "ok", "已对齐"],
  ["05 东风破", "5:15", "东风破", "5:15", "ok", "已对齐"],
  ["06 你听得到", "4:03", "你听得到", "4:03", "ok", "已对齐"],
  ["07 同一种调调", "3:52", "同一种调调", "3:43", "wait", "差 9s"],
  ["08 她的睫毛", "4:24", "她的睫毛", "4:24", "ok", "已对齐"],
  ["09 爱情悬崖", "4:22", "爱情悬崖", "4:22", "ok", "已对齐"],
  ["10 梯田", "4:13", "梯田", "4:13", "ok", "已对齐"],
  ["11 双刀", "4:52", "双刀", "4:52", "ok", "已对齐"],
];

/** 专辑匹配（对照 design/match.html）。 */
export function MatchPage() {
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
          专辑匹配
        </div>
        <div className="spacer" />
        <button className="btn btn-ghost hide-mobile">换候选</button>
        <a className="btn btn-primary" href="#/review" style={{ textDecoration: "none" }}>
          确认对齐 →
        </a>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">候选 release</div>
            <div className="cand active" style={{ marginBottom: 8 }}>
              <span className="name">叶惠美 — 周杰伦</span>
              <span className="score">91</span>
              <span className="from">
                MusicBrainz · 2003 · 11 首
                <br />
                时长向量吻合 · 2 处偏差
              </span>
            </div>
            <div className="cand" style={{ marginBottom: 8 }}>
              <span className="name">叶惠美 (2003)</span>
              <span className="score">87</span>
              <span className="from">
                网易云音乐 · 年份缺失
                <br />
                3 处时长偏差 · 无封面
              </span>
            </div>
            <div className="cand">
              <span className="name">Yeh Hui-Mei</span>
              <span className="score">71</span>
              <span className="from">
                Discogs · 罗马字标题
                <br />
                缺少 2 首 · 无曲序
              </span>
            </div>

            <div className="side-divider" />
            <div className="side-title">对齐方式</div>
            <div style={{ padding: "0 8px", fontSize: "var(--t-xs)", color: "var(--muted)", lineHeight: 1.8 }}>
              按轨号优先、时长兜底做全局最优化分配，
              <b style={{ color: "var(--text)" }}>不是逐首独立匹配</b>。
            </div>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="match-head">
            <div className="cover">叶</div>
            <div>
              <h1>叶惠美</h1>
              <div className="meta">周杰伦 · 2003 · 11 首 · 匹配到 MusicBrainz 的 11 首版本</div>
            </div>
            <div className="cands">
              <button className="cand-pill on"><b>MB</b><span>91</span></button>
              <button className="cand-pill"><b>网易云</b><span>87</span></button>
              <button className="cand-pill"><b>Discogs</b><span>71</span></button>
            </div>
          </div>

          <div className="align">
            <div className="align-head">
              <span>本地曲目</span><span>时长</span><span></span><span>源曲目</span><span>时长</span><span>状态</span>
            </div>
            {ROWS.map(([t1, n1, t2, n2, cls, label]) => (
              <div className={`align-row${cls === "wait" ? " bad" : ""}`} key={t1}>
                <span className="t">{t1}</span>
                <span className="n">{n1}</span>
                <span className="arrow">↔</span>
                <span className="t">{t2}</span>
                <span className="n">{n2}</span>
                <span>
                  <span className={`badge ${cls}`}>{label}</span>
                </span>
              </div>
            ))}
          </div>
        </main>

        <aside className="panel" style={{ overflow: "auto" }}>
          <div className="section-title" style={{ margin: "14px 12px 8px" }}>对齐结果</div>
          <div style={{ padding: "0 12px" }}>
            <div className="al-card">
              <div className="al-head">
                <span className="al-num">
                  9<span>/11</span>
                </span>
                <span className="badge ok">82% 已对齐</span>
              </div>
              <div className="al-bar">
                <i style={{ width: "82%" }} />
              </div>
              <div className="al-legend">
                <span>
                  <i className="dot ok" />
                  已对齐 9
                </span>
                <span>
                  <i className="dot warn" />
                  时长偏差 2
                </span>
                <span>
                  <i className="dot none" />
                  缺轨 0
                </span>
              </div>
            </div>
          </div>

          <div className="section-title" style={{ margin: "14px 0 4px" }}>偏差项</div>
          {[
            ["03 晴天", "4:29 ↔ 4:20", "+9s"],
            ["07 同一种调调", "3:52 ↔ 3:43", "+9s"],
          ].map(([t, d, v]) => (
            <a className="dev-row" href="#/review" key={t} onClick={(e) => e.preventDefault()}>
              <span className="dev-t">{t}</span>
              <span className="dev-d">{d}</span>
              <span className="dev-v">{v}</span>
            </a>
          ))}

          <div style={{ padding: "0 12px" }}>
            <div className="kv" style={{ marginTop: 8 }}>
              <span>专辑时长指纹</span>
              <b>偏差 3.1s</b>
            </div>
            <div className="kv">
              <span>候选分差</span>
              <b>0.04</b>
            </div>
          </div>

          <div className="side-note" style={{ padding: "10px 12px 0", margin: 0 }}>
            时长偏差通常是母带不同（现场版、加长版）。可以保留本地时长，只取元数据。
          </div>

          <div className="actions" style={{ padding: "0 12px", marginTop: 12 }}>
            <a className="btn btn-primary" href="#/review" style={{ textDecoration: "none" }}>
              确认对齐并复核
            </a>
            <button className="btn btn-ghost">保留本地时长</button>
            <button className="btn btn-subtle">换一个 release</button>
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <>
            <span>
              专辑 <b>42</b> / 120 已匹配
            </span>
            <span className="sep" />
            <span className="hide-sm">离开这个页面不会丢失进度</span>
          </>
        }
        right={<a className="link" href="#/review">去复核 →</a>}
      />
    </>
  );
}