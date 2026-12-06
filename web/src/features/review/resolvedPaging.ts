/**
 * 「已处理」列表的分页口径（#536 第 4 条 / #493 验收 2）。
 *
 * 背景：复核页以前固定 `scrapeApi.resolved({ limit: 200 })`，更早的处理记录
 * 在界面上**永远看不到**。当时的残余单把原因记成「客户端没翻页，后端本来就支持
 * limit」，核代码后发现更硬的事实：后端把 limit 夹到 1..200 且**没有 offset** ——
 * 翻不动是接口层面的，光改前端没有任何用。所以那一轮两侧一起改：
 * 后端补上 `offset`，前端把「还有没有更多 / 下一页取多少」抽成纯函数。
 *
 * **为什么最终用「放大窗口」而不是「offset 追加」**：
 * `/api/scrape/resolved` 按 `updated_at DESC` 排序，而这张表是**活的**——
 * 用户随手「恢复」一条（记录从 resolved 消失）或接受一条新建议（插到最前面），
 * offset 游标就整体错位：追加页会漏掉 / 重复若干行，用户看到的是「翻了一页却
 * 漏掉几条」。改成「窗口从 200 逐步放大到 N」后，每次请求都重新取最新 N 条，
 * 没有任何游标需要维持，恢复/新增都自动收敛。
 *
 * 后端的 `offset` 仍然保留（它对任何按时间倒序的列表都是通用能力，且后端侧
 * 已有真实 handler + 真实 SQLite 的用例钉住），只是本页不再依赖它。
 */

/** 后端把 `limit` 夹在 1..200，所以每页最多 200 条；窗口一次放大这么多。 */
export const RESOLVED_PAGE_SIZE = 200;

/** 窗口上限：防止用户连点把 `limit` 放大到后端/浏览器都吃不住。 */
export const RESOLVED_MAX_LIMIT = 5000;

/**
 * 下一次请求的窗口大小。
 *
 * 必须是**单调放大**的：如果窗口变小（比如刷新时回到 200），用户刚翻到的
 * 旧记录会突然从界面上消失——那是比「翻不动」更糟的体验。
 */
export function nextResolvedLimit(current: number): number {
  // 非法窗口（0 / 负数 / NaN）退到**正好一页**：若退成「一页 + 一页」，
  // 第一次点「加载更多」就等于连翻两层，用户会以为漏了中间那页。
  if (!Number.isFinite(current) || current <= 0) return RESOLVED_PAGE_SIZE;
  return Math.min(current + RESOLVED_PAGE_SIZE, RESOLVED_MAX_LIMIT);
}

/** `/api/scrape/resolved` 的 total 是**全量**计数，与本次 limit 无关。 */
export function resolvedMoreHint(args: {
  /** 当前已经拿到的行数。 */
  loaded: number;
  /** 后端返回的全量计数；接口失败时为 undefined。 */
  total: number | undefined;
  /** 是否正在取下一批。 */
  loadingMore: boolean;
  /** 当前请求的窗口大小；撞到上限时不再给入口（否则点了也不会多）。 */
  limit: number;
}): { show: boolean; remaining: number } {
  const { loaded, total, loadingMore, limit } = args;
  // 失败 / 未加载：total 未知，不能凭猜显示「还有 N 条」
  if (total === undefined || !Number.isFinite(total)) {
    return { show: false, remaining: 0 };
  }
  const remaining = Math.max(0, total - loaded);
  // 窗口已经到顶：即使 total 更大也取不到了，不给一个点了没反应的按钮
  const capped = limit >= RESOLVED_MAX_LIMIT;
  // 正在取下一批时不重复给入口（防连点把同一批取两次）
  return { show: remaining > 0 && !loadingMore && !capped, remaining };
}
