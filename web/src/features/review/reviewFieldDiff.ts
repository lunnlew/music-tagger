/**
 * 复核卡上「显示几条字段差异」（#661 R2）。
 *
 * 卡片一行只画 2 条 diff（设计稿 `design/redesign/review.html` 就是这样），
 * 完整对照在右侧抽屉里。问题是 3 个以上字段的提案在卡片上**看不出还有别的改动**：
 * 用户以为只有 2 处，写盘前不再确认。所以卡片要显式说「另有 N 个字段」。
 *
 * 抽成纯函数便于钉住：把 `SHOWN_FIELD_DIFFS` 改成 1（或 `hidden` 恒 0）时，
 * `web/scripts/review-field-diff.test.mjs` 必须转红。
 */

/** 卡片每列最多显示的字段差异条数。 */
export const SHOWN_FIELD_DIFFS = 2;

/** 把字段差异切成「卡片上显示的那几条」与「剩余条数」。 */
export function splitFieldDiffs<T>(changes: readonly T[]): { shown: T[]; hidden: number } {
  const shown = changes.slice(0, SHOWN_FIELD_DIFFS);
  return { shown, hidden: Math.max(0, changes.length - shown.length) };
}
