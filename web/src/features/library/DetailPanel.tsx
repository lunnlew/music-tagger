import { t } from "../../i18n";
import { Btn } from "../../components/ui";
import { useState } from "react";
import { Link, useNavigate } from "react-router-dom";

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
  const nav = useNavigate();
  // 「全部展开」：待补字段默认只列 3 条，展开后显示全部
  const [expandAll, setExpandAll] = useState(false);
  const trk = track ?? null;
  if (!trk) {
    return (
      <aside className="panel">
        <div className="detail-scroll">
          <div className="side-note" style={{ margin: 16 }}>
            
            {t("还没有曲目。先在曲库点「扫描」，或到设置里添加库根。")}
          </div>
        </div>
      </aside>
    );
  }
  const missing = trk
    ? (
        [
          ["标题", trk.title],
          ["艺术家", trk.artist],
          ["专辑", trk.album],
          ["年份", trk.year],
        ] as [string, unknown][]
      ).filter(([, v]) => v === null || v === "" || v === undefined)
    : [];

  return (
    <aside className="panel">
      <div className="detail-scroll">
        <div className="album">
          <div className="cover">{trk ? (trk.album || trk.title || "音").slice(0, 1) : "叶"}</div>
          <div>
            <h2>{trk ? trk.title || t("（无标题）") : "叶惠美"}</h2>
            <div className="meta">
              {trk ? (
                <>
                  {trk.artist || "未知艺术家"} · {trk.year ?? t("年份未知")} · {fmtDur(trk.duration_sec)}
                  <br />
                  <b>{trk.status}</b> · {trk.rel_path}
                </>
              ) : (
                <>
                  
                  {t("周杰伦 · 2003 · 11 首")}
                  <br />
                  <b>FLAC</b>  {t("· 872 MB · 导入于 3 天前")}
                </>
              )}
            </div>
          </div>
        </div>

        <div className="section-title">
          
          {t("匹配候选")}{" "}
          <span
            className="link"
            style={{ fontWeight: 500, cursor: trk ? "pointer" : "default", padding: "2px 6px", marginRight: -6 }}
            onClick={() => trk && nav(`/match?track=${trk.id}`)}
          >
            {trk ? t("去查询") : "换源"}
          </span>
        </div>

        {trk ? (
          <>
            <div
              className="cand active"
              role="button"
              tabIndex={0}
              style={{ cursor: "pointer" }}
              onClick={() => nav(`/match?track=${trk.id}`)}
              onKeyDown={(e) => {
                if (e.key === "Enter" || e.key === " ") nav(`/match?track=${trk.id}`);
              }}
              title={t("点这里到匹配页查询候选")}
            >
              <span className="name">{t("尚未查询候选")}</span>
              <span className="score">—</span>
              <span className="from">{t("点这里会调用 /api/match 真查 MusicBrainz")}</span>
            </div>
            <div className="side-note" style={{ margin: "8px 0 0" }}>
              
              {t("源返回候选后，逐轨对比与采纳会出现在匹配页。")}
            </div>
          </>
        ) : (
          <>
            <div className="cand active">
              <span className="name">{t("叶惠美 — 周杰伦")}</span>
              <span className="score">96</span>
              <span className="from">{t("MusicBrainz · 2003 · 11 首 · 时长全部吻合")}</span>
            </div>
            <div className="cand">
              <span className="name">{t("叶惠美 (2003)")}</span>
              <span className="score">88</span>
              <span className="from">{t("网易云音乐 · 年份缺失 · 1 首时长差 9s")}</span>
            </div>
            <div className="cand">
              <span className="name">Yeh Hui-Mei</span>
              <span className="score">71</span>
              <span className="from">{t("Discogs · 罗马字标题 · 无封面")}</span>
            </div>
          </>
        )}

        <div className="section-title">
          {trk ? `待补字段 ${missing.length} 项` : "将变更 3 项"}
          {(!trk || missing.length > 3) && (
          <span
            className="link"
            style={{ fontWeight: 500, cursor: "pointer", userSelect: "none" }}
            onClick={() => setExpandAll((v) => !v)}
          >
            {expandAll ? t("收起") : t("全部展开")}
          </span>
          )}
        </div>

        {trk ? (
          missing.length === 0 ? (
            <div className="diff-row same">
              <span className="k">{t("完整")}</span>
              <span className="now">—</span>
              <span className="arrow">=</span>
              <span className="to">{t("无待补字段")}</span>
            </div>
          ) : (
            (expandAll ? missing : missing.slice(0, 3)).map(([k]) => (
              <div className="diff-row" key={k}>
                <span className="k">{k}</span>
                <span className="now">{t("空")}</span>
                <span className="arrow">→</span>
                <span className="to">{t("待填入")}</span>
              </div>
            ))
          )
        ) : (
          <>
            <div className="diff-row">
              <span className="k">{t("专辑艺术家")}</span>
              <span className="now">{t("空")}</span>
              <span className="arrow">→</span>
              <span className="to">{t("周杰伦")}</span>
            </div>
            <div className="diff-row">
              <span className="k">{t("年份")}</span>
              <span className="now">2002</span>
              <span className="arrow">→</span>
              <span className="to">2003</span>
            </div>
            <div className="diff-row">
              <span className="k">{t("流派")}</span>
              <span className="now">{t("空")}</span>
              <span className="arrow">→</span>
              <span className="to">{t("华语流行")}</span>
            </div>
            <div className="diff-row same">
              <span className="k">{t("标题")}</span>
              <span className="now">{t("以父之名")}</span>
              <span className="arrow">=</span>
              <span className="to">{t("以父之名")}</span>
            </div>
          </>
        )}

        <div className="actions">
          {trk ? (
            <>
              <Btn variant="primary" onClick={() => nav(`/match?track=${trk.id}`)}>
                {t("查询候选")}
              </Btn>
              <Link className="btn btn-ghost" to={`/track/${trk.id}`} style={{ textDecoration: "none" }}>
                
                {t("打开单曲编辑")}
              </Link>
            </>
          ) : (
            <>
              <Btn variant="primary">{t("应用 3 项到 11 首")}</Btn>
              <a className="btn btn-ghost" href="/track/1" style={{ textDecoration: "none" }}>
                
                {t("打开单曲编辑")}
              </a>
            </>
          )}
        </div>
      </div>
    </aside>
  );
}