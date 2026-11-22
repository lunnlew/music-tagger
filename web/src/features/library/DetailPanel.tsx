import { Btn } from "../../components/ui";
import { Link } from "react-router-dom";

export interface DetailTrack {
  id: number;
  title: string | null;
  artist: string | null;
  album: string | null;
  year: number | null;
  duration_sec: number;
  rel_path: string;
  status: string;
}

const fmtDur = (s: number) => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;

/** 曲库右栏：真实曲目信息 / 待补字段 / 去匹配入口。 */
export function DetailPanel({ track }: { track?: DetailTrack | null }) {
  const t = track ?? null;
  if (!t) {
    return (
      <aside className="panel">
        <div className="detail-scroll">
          <div className="side-note" style={{ margin: 16 }}>
            还没有曲目。先在曲库点「扫描」，或到设置里添加库根。
          </div>
        </div>
      </aside>
    );
  }
  const missing = t
    ? (
        [
          ["标题", t.title],
          ["艺术家", t.artist],
          ["专辑", t.album],
          ["年份", t.year],
        ] as [string, unknown][]
      ).filter(([, v]) => v === null || v === "" || v === undefined)
    : [];

  return (
    <aside className="panel">
      <div className="detail-scroll">
        <div className="album">
          <div className="cover">{t ? (t.album || t.title || "音").slice(0, 1) : "叶"}</div>
          <div>
            <h2>{t ? t.title || "（无标题）" : "叶惠美"}</h2>
            <div className="meta">
              {t ? (
                <>
                  {t.artist || "未知艺术家"} · {t.year ?? "年份未知"} · {fmtDur(t.duration_sec)}
                  <br />
                  <b>{t.status}</b> · {t.rel_path}
                </>
              ) : (
                <>
                  周杰伦 · 2003 · 11 首
                  <br />
                  <b>FLAC</b> · 872 MB · 导入于 3 天前
                </>
              )}
            </div>
          </div>
        </div>

        <div className="section-title">
          匹配候选 <span className="link" style={{ fontWeight: 500 }}>{t ? "去查询" : "换源"}</span>
        </div>

        {t ? (
          <>
            <div className="cand active">
              <span className="name">尚未查询候选</span>
              <span className="score">—</span>
              <span className="from">点「查询候选」会调用 /api/match 真查 MusicBrainz</span>
            </div>
            <div className="side-note" style={{ margin: "8px 0 0" }}>
              源返回候选后，逐轨对比与采纳会出现在匹配页。
            </div>
          </>
        ) : (
          <>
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
          </>
        )}

        <div className="section-title">
          {t ? `待补字段 ${missing.length} 项` : "将变更 3 项"}
          <span className="link" style={{ fontWeight: 500 }}>全部展开</span>
        </div>

        {t ? (
          missing.length === 0 ? (
            <div className="diff-row same">
              <span className="k">完整</span>
              <span className="now">—</span>
              <span className="arrow">=</span>
              <span className="to">无待补字段</span>
            </div>
          ) : (
            missing.map(([k]) => (
              <div className="diff-row" key={k}>
                <span className="k">{k}</span>
                <span className="now">空</span>
                <span className="arrow">→</span>
                <span className="to">待填入</span>
              </div>
            ))
          )
        ) : (
          <>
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
          </>
        )}

        <div className="actions">
          {t ? (
            <>
              <Btn variant="primary">查询候选</Btn>
              <Link className="btn btn-ghost" to={`/track/${t.id}`} style={{ textDecoration: "none" }}>
                打开单曲编辑
              </Link>
            </>
          ) : (
            <>
              <Btn variant="primary">应用 3 项到 11 首</Btn>
              <a className="btn btn-ghost" href="#/track/1" style={{ textDecoration: "none" }}>
                打开单曲编辑
              </a>
            </>
          )}
        </div>
      </div>
    </aside>
  );
}