/** U3：候选打分构成——所有候选逐字段对比，分数来自 /api/match 的 score_breakdown。
 *
 * #967：表格同时是**选择器**。以前这里只能看：候选多了要换一个，得回头去点左栏
 * 列表或右上角 pill；表格里明明列着全部候选，却不能选。现在每一行都是可聚焦的
 * 选择按钮（`aria-pressed` = 是否当前选中），点整行或行内按钮都能切候选。
 *
 * 文案函数由调用方传入（`t`）：这样这个视图能在 node 里用 `renderToStaticMarkup`
 * 断言渲染结果，不必在测试里拉起整个 i18n/浏览器环境。
 */
import { useId } from "react";

import type { MatchCand } from "../../api/client";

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

/** 只收 `t(key, vars)` 这一种调用；语言由调用方闭包进去。 */
export type ScoreTableTranslate = (key: string, vars?: Record<string, string | number>) => string;

export function ScoreBreakdownTable({
  candidates,
  t,
  activeIndex = -1,
  onPick,
}: {
  candidates: MatchCand[];
  t: ScoreTableTranslate;
  /** 当前选中的候选下标；-1 = 还没选（后端判「分数接近」且用户没选，或还没有候选）。 */
  activeIndex?: number;
  /** 点某一行时选中该下标。不传 = 只读表格（其它调用方不受影响）。 */
  onPick?: (index: number) => void;
}) {
  const captionId = useId();

  if (candidates.length === 0) {
    return (
      <>
        <h2 className="section-title sb-heading">{t("候选打分构成")}</h2>
        <p className="sb-note">{t("暂无候选，无法比较打分构成")}</p>
      </>
    );
  }

  const hasMissing = candidates.some((c) => !c.score_breakdown?.dimensions?.length);
  const selectable = onPick !== undefined;
  return (
    <>
      <h2 className="section-title sb-heading">{t("候选打分构成")}</h2>
      {candidates.length === 1 && (
        <p className="sb-note">{t("只有一个候选：仍展示它的分字段构成，但暂无其它候选可比")}</p>
      )}
      {hasMissing && (
        <p className="sb-note">{t("部分候选没有七维构成（指纹置信度直接给出），分字段显示为 —")}</p>
      )}
      <div className="sb-wrap" role="region" aria-labelledby={captionId} tabIndex={0}>
        <table className="sb-table" data-selectable={selectable ? "true" : undefined}>
          <caption id={captionId}>{t("总分按候选原始分显示；每格是实际贡献，下面标出相似度 × 权重")}</caption>
          <thead>
            <tr>
              <th scope="col">{t("候选 / 来源")}</th>
              <th scope="col">{t("总分")}</th>
              {DIMENSIONS.map((key) => (
                <th scope="col" key={key}>{t(DIMENSION_LABEL[key])}</th>
              ))}
            </tr>
          </thead>
          <tbody>
            {candidates.map((cand, i) => (
              <ScoreRow
                key={`${cand.source}-${cand.release_id}-${i}`}
                cand={cand}
                index={i}
                active={i === activeIndex}
                t={t}
                onPick={onPick}
              />
            ))}
          </tbody>
        </table>
      </div>
    </>
  );
}

function ScoreRow({
  cand,
  index,
  active,
  t,
  onPick,
}: {
  cand: MatchCand;
  index: number;
  active: boolean;
  t: ScoreTableTranslate;
  onPick?: (index: number) => void;
}) {
  const detail = cand.score_breakdown;
  const selectable = onPick !== undefined;
  const face = (
    <>
      <span className="sb-src">{cand.source}</span>
      <span className="sb-title">{cand.title}{cand.artist ? ` — ${cand.artist}` : ""}</span>
    </>
  );
  return (
    <tr
      data-testid={`match-score-row-${index}`}
      data-active={active ? "true" : undefined}
      className={active ? "sb-row-on" : undefined}
      onClick={selectable ? () => onPick(index) : undefined}
    >
      <th scope="row" className="sb-cand">
        {selectable ? (
          <button
            type="button"
            className="sb-pick"
            aria-pressed={active}
            data-testid={`match-score-pick-${index}`}
            onClick={(e) => {
              // 整行也有 onClick；按钮自己处理一次，避免同一次点击选两次。
              e.stopPropagation();
              onPick(index);
            }}
          >
            {face}
          </button>
        ) : (
          face
        )}
      </th>
      <td className="sb-total num" data-label={t("总分")}>
        <span className="sb-val">{Math.round(cand.score * 100)}</span>
        <span className="sb-bar" aria-hidden="true">
          <i style={{ width: `${Math.max(0, Math.min(100, Math.round(cand.score * 100)))}%` }} />
        </span>
      </td>
      {DIMENSIONS.map((key) => {
        const d = detail?.dimensions.find((x) => x.field === key);
        const label = t(d?.label ?? DIMENSION_LABEL[key]);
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
