/** U3：候选打分构成——所有候选逐字段对比，分数来自 /api/match 的 score_breakdown。 */
import { useId } from "react";

import type { MatchCand } from "../../api/client";
import { t, type Lang } from "../../i18n";

const DIMENSIONS = ["title", "artist", "album", "duration", "track", "trust", "year"] as const;
const DIMENSION_LABEL: Record<(typeof DIMENSIONS)[number], string> = {
  title: "标题",
  artist: "艺术家",
  album: "专辑",
  duration: "时长",
  track: "曲序",
  trust: "源可信度",
  year: "年份",
};

export function ScoreBreakdownTable({
  candidates,
  lang,
}: {
  candidates: MatchCand[];
  lang: Lang;
}) {
  const captionId = useId();

  if (candidates.length === 0) {
    return (
      <>
        <h2 className="section-title sb-heading">{t("候选打分构成", lang)}</h2>
        <p className="sb-note">{t("暂无候选，无法比较打分构成", lang)}</p>
      </>
    );
  }

  const hasMissing = candidates.some((c) => !c.score_breakdown?.dimensions?.length);
  return (
    <>
      <h2 className="section-title sb-heading">{t("候选打分构成", lang)}</h2>
      {candidates.length === 1 && (
        <p className="sb-note">{t("只有一个候选：仍展示它的分字段构成，但暂无其它候选可比", lang)}</p>
      )}
      {hasMissing && (
        <p className="sb-note">{t("部分候选没有七维构成（指纹置信度直接给出），分字段显示为 —", lang)}</p>
      )}
      <div className="sb-wrap" role="region" aria-labelledby={captionId} tabIndex={0}>
        <table className="sb-table">
          <caption id={captionId}>{t("总分按候选原始分显示；每格是实际贡献，下面标出相似度 × 权重", lang)}</caption>
          <thead>
            <tr>
              <th scope="col">{t("候选 / 来源", lang)}</th>
              <th scope="col">{t("总分", lang)}</th>
              {DIMENSIONS.map((key) => (
                <th scope="col" key={key}>{t(DIMENSION_LABEL[key], lang)}</th>
              ))}
            </tr>
          </thead>
          <tbody>
            {candidates.map((cand, i) => (
              <ScoreRow key={`${cand.source}-${cand.release_id}-${i}`} cand={cand} lang={lang} />
            ))}
          </tbody>
        </table>
      </div>
    </>
  );
}

function ScoreRow({ cand, lang }: { cand: MatchCand; lang: Lang }) {
  const detail = cand.score_breakdown;
  return (
    <tr>
      <th scope="row" className="sb-cand">
        <span className="sb-src">{cand.source}</span>
        <span className="sb-title">{cand.title}{cand.artist ? ` — ${cand.artist}` : ""}</span>
      </th>
      <td className="sb-total num" data-label={t("总分", lang)}>
        <span className="sb-val">{Math.round(cand.score * 100)}</span>
        <span className="sb-bar" aria-hidden="true">
          <i style={{ width: `${Math.max(0, Math.min(100, Math.round(cand.score * 100)))}%` }} />
        </span>
      </td>
      {DIMENSIONS.map((key) => {
        const d = detail?.dimensions.find((x) => x.field === key);
        const label = t(d?.label ?? DIMENSION_LABEL[key], lang);
        if (!d) {
          return <td key={key} className="sb-na" data-label={label}>—</td>;
        }
        const ev = d.evidence.find((e) => e.field === key);
        const evText = ev ? t("{a} 家一致 · {c} 家冲突", { a: ev.agree, c: ev.conflict }) : "";
        const tip = `${label}：${d.score.toFixed(2)} × ${d.weight.toFixed(2)}${evText ? ` · ${evText}` : ""}`;
        return (
          <td
            key={key}
            data-label={label}
            className={d.known ? undefined : "sb-unknown"}
            title={tip}
          >
            <span className="sb-val num">{d.contribution.toFixed(2)}</span>
            <span className="sb-sub num">{d.score.toFixed(2)}×{d.weight.toFixed(2)}</span>
            {ev && (ev.agree > 0 || ev.conflict > 0) && (
              <span className="sb-ev num" aria-hidden="true">
                {ev.agree > 0 ? `+${ev.agree}` : ""}
                {ev.conflict > 0 ? `−${ev.conflict}` : ""}
              </span>
            )}
          </td>
        );
      })}
    </tr>
  );
}
