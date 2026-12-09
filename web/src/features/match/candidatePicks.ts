/**
 * 匹配页候选条的可见窗口（#961）。
 *
 * 病根：`MatchPage` 把候选条写死成 `cands.slice(0, 4)`，而侧栏同时显示
 * 「候选 release N」。候选超过 4 个时，第 5 个以后**没有任何入口**——
 * 用户选不到更合适的那个去确认对齐/写入。
 *
 * 这里只回答「默认显示前几个 / 还有几个被折叠」，页面据此渲染 pill 与
 * 「加载更多」按钮。选中态仍是候选下标，展开不改变任何下标语义。
 */

/** 候选条默认显示的 pill 数（头部空间有限，与旧实现一致）。 */
export const CAND_PILLS_VISIBLE = 4;

/** 非负整数化：负数/小数/NaN 都按 0 处理，别把 `-1` 传成 `Array.from({length:-1})`。 */
const count = (total: number): number => (Number.isFinite(total) ? Math.max(0, Math.trunc(total)) : 0);

/**
 * 当前该渲染哪些候选下标。
 *
 * - 默认：前 `CAND_PILLS_VISIBLE` 个；
 * - 展开后（`expanded=true`）：全部；
 * - 候选不足 4 个：全部（不补空位）。
 */
export function visibleCandidateIndexes(total: number, expanded: boolean): number[] {
  const n = count(total);
  const shown = expanded ? n : Math.min(n, CAND_PILLS_VISIBLE);
  return Array.from({ length: shown }, (_, i) => i);
}

/**
 * 还有几个候选没显示——即「加载更多 +N」里的 N。
 * 展开后或本来就不超过 4 个时返回 0（调用方据此不渲染按钮）。
 */
export function hiddenCandidateCount(total: number, expanded: boolean): number {
  if (expanded) return 0;
  return Math.max(0, count(total) - CAND_PILLS_VISIBLE);
}
