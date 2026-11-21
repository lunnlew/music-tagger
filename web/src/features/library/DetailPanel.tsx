import { Btn } from "../../components/ui";

/** 曲库右栏：专辑信息 / 匹配候选 / 将变更（对照 design/library.html）。 */
export function DetailPanel() {
  return (
    <aside className="panel">
      <div className="detail-scroll">
        <div className="album">
          <div className="cover">叶</div>
          <div>
            <h2>叶惠美</h2>
            <div className="meta">
              周杰伦 · 2003 · 11 首
              <br />
              <b>FLAC</b> · 872 MB · 导入于 3 天前
            </div>
          </div>
        </div>

        <div className="section-title">
          匹配候选 <span className="link" style={{ fontWeight: 500 }}>换源</span>
        </div>

        <div className="cand active">
          <span className="name">叶惠美 — 周杰伦</span>
          <span className="score">96</span>
          <span className="from">MusicBrainz · 2003 · 11 首 · 时长全部吻合</span>
        </div>
        <div className="cand">
          <span className="name">叶惠美 (2003)</span>
          <span className="score">88</span>
          <span className="from">网易云音乐 · 年份缺失 · 1 首时长差 9s</span>
        </div>
        <div className="cand">
          <span className="name">Yeh Hui-Mei</span>
          <span className="score">71</span>
          <span className="from">Discogs · 罗马字标题 · 无封面</span>
        </div>

        <div className="section-title">
          将变更 3 项 <span className="link" style={{ fontWeight: 500 }}>全部展开</span>
        </div>

        <div className="diff-row">
          <span className="k">专辑艺术家</span>
          <span className="now">空</span>
          <span className="arrow">→</span>
          <span className="to">周杰伦</span>
        </div>
        <div className="diff-row">
          <span className="k">年份</span>
          <span className="now">2002</span>
          <span className="arrow">→</span>
          <span className="to">2003</span>
        </div>
        <div className="diff-row">
          <span className="k">流派</span>
          <span className="now">空</span>
          <span className="arrow">→</span>
          <span className="to">华语流行</span>
        </div>
        <div className="diff-row same">
          <span className="k">标题</span>
          <span className="now">以父之名</span>
          <span className="arrow">=</span>
          <span className="to">以父之名</span>
        </div>

        <div className="actions">
          <Btn variant="primary">应用 3 项到 11 首</Btn>
          <a className="btn btn-ghost" href="#/track/1" style={{ textDecoration: "none" }}>
            打开单曲编辑
          </a>
        </div>
      </div>
    </aside>
  );
}