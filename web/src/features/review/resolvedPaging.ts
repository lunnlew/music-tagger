/**
 * 「已处理」列表的分页口径（#536 第 4 条 / #493 验收 2）。
 *
 * 背景：复核页以前固定 `scrapeApi.resolved({ limit: 200 })`，而更早的处理记录
 * 在界面上**永远看不到**。当时以为是「前端没翻页」，实际是后端把 limit 夹到 200
 * 且没有 offset —— 接口根本翻不动（本轮补上了）。
 *
 * 这里把「要不要给加载更多」「下一页从哪开始」抽成纯函数：
 * 组件只管渲染，判定不写在 JSX 里，才能用 node 直接钉住。
 */

/** 一页取多少条：与后端 limit 上限（200）一致，取满才算「可能还有更多」。 */
export const RESOLVED_PAGE_SIZE = 200;

/** `/api/scrape/resolved` 的 total 是**全量**计数，与本次 offset 无关。 */
export function resolvedMoreHint(args: {
  /** 已加载的行数（不是页数 —— 刷新后可能只剩一页）。 */
  loaded: number;
  /** 后端返回的全量计数；接口失败时为 undefined。 */
  total: number | undefined;
  /** 是否正在取下一页。 */
  loadingMore: boolean;
}): { show: boolean; remaining: number } {
  const { loaded, total, loadingMore } = args;
  // 失败 / 未加载：total 未知，不能凭猜显示「还有 N 条」
  if (total === undefined || !Number.isFinite(total)) {
    return { show: false, remaining: 0 };
  }
  const remaining = Math.max(0, total - loaded);
  // 有一条没加载完就显示；正在取下一页时不重复给按钮（防连点把同一页取两次）
  return { show: remaining > 0 && !loadingMore, remaining };
}

/**
 * 下一页的 offset = 已加载行数。
 *
 * 必须用**行数**而不是页数 × 每页大小：中间有记录被恢复（放回复核队列）后，
 * 已加载的页会变短，按页数算会跳过记录，用户就会「翻了一页却漏掉几条」。
 */
export function resolvedNextOffset(loaded: number): number {
  return Math.max(0, loaded);
}
