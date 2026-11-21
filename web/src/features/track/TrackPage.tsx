import { Link, useParams } from "react-router-dom";
import { Appbar } from "../../components/Appbar";
import { Statusbar } from "../../components/Statusbar";

const TRACKS = [
  "01 以父之名",
  "02 懦夫",
  "03 晴天",
  "04 三年二班",
  "05 东风破",
  "06 你听得到",
  "07 同一种调调",
  "08 她的睫毛",
  "09 爱情悬崖",
  "10 梯田",
  "11 双刀",
];

/** 单曲编辑（对照 design/track.html）。 */
export function TrackPage() {
  const { id } = useParams();
  // 设计稿的演示状态是 03 晴天；/track/0 或缺失时显示它
  const zeroIsDemo = id === undefined || id === "0";
  const raw = parseInt(id || "0", 10);
  const idx = zeroIsDemo ? 2 : Math.min(Math.max(raw - 1, 0), TRACKS.length - 1);
  const title = TRACKS[idx].replace(/^\d+ /, "");

  return (
    <>
      <Appbar>
        <Link className="btn btn-ghost" to="/library" style={{ textDecoration: "none" }}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
            <path d="m14 6-6 6 6 6" />
          </svg>
          曲库
        </Link>
        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>
          编辑曲目
        </div>
        <div className="spacer" />
        <span className="badge wait hide-mobile" style={{ marginRight: 8 }}>1 处改动</span>
        <button className="btn btn-ghost hide-mobile">放弃修改</button>
        <button className="btn btn-primary">保存更改</button>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">叶惠美 · 11 首</div>
            {TRACKS.map((t, i) => (
              <Link className={`nav-item${i === idx ? " active" : ""}`} to={`/track/${i + 1}`} key={t}>
                {t}
              </Link>
            ))}
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="review-head" style={{ padding: "14px 16px", borderBottom: "1px solid var(--line)", alignItems: "center" }}>
            <div>
              <h1 style={{ fontSize: "var(--t-lg)", marginBottom: 2 }}>
                {String(idx + 1).padStart(2, "0")} {title}
              </h1>
              <div className="meta">FLAC · 44.1 kHz / 16 bit · 5:42 · 38.4 MB</div>
            </div>
            <div className="reason-row" style={{ marginLeft: "auto" }}>
              <span className="reason info">1 个字段与源不一致</span>
              <span className="reason">已锁定：封面</span>
            </div>
          </div>

          <div style={{ flex: 1, minHeight: 0, overflow: "auto", padding: "10px 16px 16px" }}>
            <div className="edit-row">
              <span className="k">标题</span>
              <div className="v">
                <input className="dup" defaultValue={title} aria-label="标题" />
                <span className="edit-note">源：{title}</span>
              </div>
            </div>
            <div className="edit-row">
              <span className="k">艺术家</span>
              <div className="v"><input defaultValue="周杰伦" aria-label="艺术家" /></div>
            </div>
            <div className="edit-row">
              <span className="k">专辑</span>
              <div className="v"><input defaultValue="叶惠美" aria-label="专辑" /></div>
            </div>
            <div className="edit-row">
              <span className="k">专辑艺术家</span>
              <div className="v"><input defaultValue="周杰伦" aria-label="专辑艺术家" /></div>
            </div>
            <div className="edit-row">
              <span className="k">年份</span>
              <div className="v"><input defaultValue="2003" aria-label="年份" style={{ maxWidth: 96 }} /></div>
            </div>
            <div className="edit-row">
              <span className="k">轨号 / 碟号</span>
              <div className="v">
                <input defaultValue={idx + 1} aria-label="轨号" style={{ maxWidth: 72 }} />
                <span style={{ color: "var(--muted)" }}>/</span>
                <input defaultValue={TRACKS.length} aria-label="轨号总数" style={{ maxWidth: 72 }} />
                <span style={{ color: "var(--muted)", margin: "0 4px" }}>·</span>
                <input defaultValue={1} aria-label="碟号" style={{ maxWidth: 72 }} />
              </div>
            </div>
            <div className="edit-row">
              <span className="k">流派</span>
              <div className="v"><input defaultValue="华语流行" aria-label="流派" /></div>
            </div>
            <div className="edit-row">
              <span className="k">作曲</span>
              <div className="v"><input defaultValue="周杰伦" aria-label="作曲" /></div>
            </div>
            <div className="edit-row">
              <span className="k">ISRC</span>
              <div className="v"><input defaultValue="TW-A21-03-00003" aria-label="ISRC" style={{ fontFamily: "var(--mono)", fontSize: 12 }} /></div>
            </div>

            <div className="section-title" style={{ margin: "16px 0 8px" }}>
              歌词 <span className="link" style={{ fontWeight: 500 }}>编辑</span>
            </div>
            <div className="lyrics-box">
              故事的小黄花 从出生那年就飘着<br />
              童年的荡秋千 随记忆一直晃到现在<br />
              吹着前奏望着天空 我想起花瓣试着掉落
            </div>

            <div className="side-note" style={{ margin: "14px 0 0" }}>保存后生成一条版本记录，可回退；放弃则不留痕迹。</div>
          </div>
        </main>

        <aside className="panel" style={{ overflow: "auto" }}>
          <div style={{ padding: "14px 12px 0" }}>
            <div className="cover" style={{ width: "100%", height: 150, fontSize: 44, borderRadius: 12 }}>叶</div>
            <div style={{ display: "flex", gap: 8, marginTop: 8 }}>
              <button className="btn btn-ghost" style={{ flex: 1, justifyContent: "center", fontSize: 12 }}>更换封面</button>
              <button className="btn btn-subtle" style={{ fontSize: 12 }}>移除</button>
            </div>
          </div>

          <div className="section-title" style={{ margin: "14px 12px 6px" }}>文件</div>
          <div style={{ padding: "0 12px" }}>
            <div className="kv"><span>格式</span><b>FLAC 16/44.1</b></div>
            <div className="kv"><span>大小</span><b>38.4 MB</b></div>
            <div className="kv"><span>路径</span><b style={{ fontFamily: "var(--mono)", fontSize: "var(--t-xs)" }}>周杰伦/叶惠美/03.flac</b></div>
          </div>

          <div className="section-title" style={{ margin: "14px 12px 6px" }}>最近修改</div>
          <div className="timeline" style={{ padding: "0 12px" }}>
            <div className="tl-item" style={{ paddingBottom: 12 }}>
              <span className="tl-dot scrape" />
              <div>
                <div className="tl-top"><span className="tl-op">刮削 MusicBrainz</span><span className="tl-ts">14:02</span></div>
                <div className="tl-meta">3 个字段</div>
              </div>
            </div>
            <div className="tl-item">
              <span className="tl-dot ext" />
              <div>
                <div className="tl-top"><span className="tl-op">外部修改</span><span className="tl-ts">昨天</span></div>
                <div className="tl-meta">2 个字段</div>
              </div>
            </div>
          </div>

          <div className="actions" style={{ padding: "0 12px", marginTop: 8 }}>
            <Link className="btn btn-ghost" to="/history" style={{ textDecoration: "none" }}>查看完整历史</Link>
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <>
            <span>
              第 {idx + 1} 首 / 共 {TRACKS.length} 首
            </span>
            <span className="sep" />
            <span className="hide-sm">保存前可随时放弃</span>
          </>
        }
        right={<Link className="link" to="/review">逐首核对 →</Link>}
      />
    </>
  );
}