import { Appbar } from "../../components/Appbar";
import { Statusbar } from "../../components/Statusbar";

const TRACKS: [string, string][] = [
  ["01 以父之名", "3"],
  ["02 懦夫", "3"],
  ["03 晴天", "5"],
  ["04 三年二班", "2"],
  ["05 东风破", "4"],
  ["06 你听得到", "2"],
  ["07 同一种调调", "1"],
  ["08 她的睫毛", "2"],
  ["09 爱情悬崖", "2"],
  ["10 梯田", "1"],
  ["11 双刀", "3"],
];

const TL: [string, string, string, string, string, string, boolean, string?][] = [
  ["scrape", "刮削 MusicBrainz", "V-1024", "2026-11-21 14:02", "wait", "3 字段变更", true, "与第 7 轨时长同时偏差"],
  ["ext", "外部修改（Mp3tag）", "V-1023", "2026-11-20 09:11", "none", "2 字段变更", false, "非本工具写入，已记录"],
  ["user", "手动编辑", "V-1022", "2026-11-19 22:40", "none", "1 字段变更", false, "专辑艺术家"],
  ["fix", "编码修复", "V-1021", "2026-11-18 10:20", "none", "2 字段变更", false, "GB18030 → UTF-8"],
  ["", "导入", "V-1020", "2026-11-15 18:03", "none", "首次入库", false, "来自 D:\\Downloads"],
];

/** 历史版本（对照 design/history.html）。 */
export function HistoryPage() {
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
          历史版本
        </div>
        <div className="spacer" />
        <button className="btn btn-ghost hide-mobile">对比任意两个版本</button>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">叶惠美 · 11 首</div>
            {TRACKS.map(([name, n]) => (
              <a className={`nav-item${name === "03 晴天" ? " active" : ""}`} href="#/history" key={name} onClick={(e) => e.preventDefault()}>
                {name}
                <span className="count">{n}</span>
              </a>
            ))}
            <div className="side-divider" />
            <div className="side-title">说明</div>
            <div style={{ padding: "0 8px", fontSize: "var(--t-xs)", color: "var(--muted)", lineHeight: 1.8 }}>
              回退不会删除历史，而是生成一条新的「回退」记录。
            </div>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column", overflow: "auto" }}>
          <div className="report-head">
            <h1>03 晴天</h1>
            <div className="meta">当前：晴天 · 周杰伦 · 叶惠美 · 2003 · 5 个版本</div>
          </div>

          <div className="timeline">
            {TL.map(([dot, op, id, ts, bCls, bLabel, sel, reason]) => (
              <div className={`tl-item${sel ? " sel" : ""}`} key={id}>
                <span className={`tl-dot ${dot}`} />
                <div style={{ minWidth: 0 }}>
                  <div className="tl-top">
                    <span className="tl-op">{op}</span>
                    <span className="tl-id">{id}</span>
                    <span className="tl-ts">{ts}</span>
                  </div>
                  <div className="tl-meta">
                    <span className={`badge ${bCls}`}>{bLabel}</span>
                    {reason && (
                      <span className={`tl-reason${sel ? " warn" : ""}`}>{reason}</span>
                    )}
                  </div>
                </div>
              </div>
            ))}
          </div>

          <div style={{ borderTop: "1px solid var(--line)", padding: "12px 16px 4px", fontSize: "var(--t-xs)", color: "var(--muted)" }}>
            选中版本：2026-11-21 14:02 · 刮削 MusicBrainz
          </div>

          <div className="diff-table" style={{ padding: "0 0 12px" }}>
            {[
              ["标题", "晴天", "=", "晴天"],
              ["专辑", "叶惠美", "=", "叶惠美"],
              ["年份", "2002", "→", "2003"],
              ["流派", "—", "→", "华语流行"],
              ["封面", "500×500", "→", "1200×1200"],
            ].map(([k, now, arrow, to]) => (
              <div className={`diff-row2${arrow === "→" ? " changed" : ""}`} key={k}>
                <span><span className="checkbox" /></span>
                <span className="k">{k}</span>
                <span className="now">{now}</span>
                <span className="arrow">{arrow}</span>
                <span className="to">{to}</span>
              </div>
            ))}
          </div>
        </main>

        <aside className="panel" style={{ overflow: "auto" }}>
          <div className="section-title" style={{ margin: "14px 12px 8px" }}>回退到选中版本</div>
          <div style={{ padding: "0 12px" }}>
            <div className="rv-card">
              <div className="rv-state">
                <span className="rv-label">当前状态</span>
                <span className="rv-main">
                  晴天<em>2002 · 无流派</em>
                </span>
              </div>
              <div className="rv-arrow">回退</div>
              <div className="rv-state target">
                <span className="rv-label">选中版本 · 2026-11-21 14:02</span>
                <span className="rv-main">
                  晴天<em>2003 · 华语流行</em>
                </span>
              </div>
            </div>

            <div className="kv"><span>影响</span><b>1 首 · 3 个字段</b></div>
            <div className="kv"><span>文件快照</span><b style={{ color: "var(--success)" }}>可用</b></div>
            <div className="kv"><span>操作后</span><b>新增一条记录，不删历史</b></div>
          </div>

          <div className="actions" style={{ padding: "0 12px", marginTop: 14 }}>
            <button className="btn btn-primary">回退到此版本</button>
            <button className="btn btn-ghost">与当前版本对比</button>
          </div>

          <div className="side-note" style={{ padding: "10px 12px 0", margin: 0 }}>
            回退会生成一条<b>新的</b>版本记录，随时还能再回退；标签与文件都会还原到快照状态。
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <>
            <span className="hide-sm">保留 20 个版本/首 · 最早可追溯 2026-10-01</span>
            <span className="sep" />
            <span className="hide-sm">当前版本 V-1024</span>
          </>
        }
        right={<a className="link" href="#/jobs">任务中心 →</a>}
      />
    </>
  );
}