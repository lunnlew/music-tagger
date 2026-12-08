/**
 * 「已处理」列表的分页（#536 第 4 条 / #493 验收 2）。
 *
 * 病根：复核页固定 `scrapeApi.resolved({ limit: 200 })`，更早的处理记录在界面上
 * **永远看不到**。残余单把它记成「客户端没翻页，后端本来就支持 limit」，核代码后
 * 更硬的事实是：后端把 `limit` 夹在 `1..200`，原本也没有 `offset` —— 翻不动是接口
 * 层面的，光改前端没用。
 *
 * 走过的弯路（值得留着，别再走一遍）：
 *  ① 「放大窗口」（把 limit 从 200 加到 400…）**不成立**：后端 `clamp(1, 200)`，
 *     `limit=400` 与 `limit=200` 回的都是最新 200 行，第 201 条照样取不到。
 *     当时的 e2e 把后端桩成 `slice(0, limit)`（假设 400 会兑现 400 行），于是
 *     测试是绿的而功能是坏的 —— 桩比真实后端宽松，就是假绿。
 *  ② 「offset 追加 + 每次重取」会漂移：这张表按 `updated_at DESC` 排序且是活的，
 *     中间恢复一条或新处理一条，游标就整体错位，追加页会漏行/重复。
 *
 * 最终方案：**按页取、每页都用同一条按时间倒序的游标口径，且从最新往回翻**
 *  —— 第一页 `offset=0, limit=200`；之后每次 `offset = 已加载行数, limit=200`。
 * 为避免「翻了 N 页后整段重取」的 O(n²) 开销，这里只在**必须重取**的时候重取：
 * 处理/恢复之后（本地知道数据变了），而不是每次请求都重来。
 *
 * 本文件只放纯判定，组件负责渲染。
 */

/** 一页大小。**必须 ≤ 后端 clamp 上限 200**，否则请求的 limit 会被静默夹小。 */
export const RESOLVED_PAGE_SIZE = 200;

/** 后端把 `limit` 夹在 1..200 —— 这个常量要与 `scrape.rs` 的 clamp 一致。 */
export const RESOLVED_BACKEND_LIMIT_CAP = 200;

/**
 * 下一页的 offset（= 已加载行数）。
 *
 * 用行数而不是「页数 × 每页大小」：中间有记录被恢复走，已加载页会变短，
 * 按页数算会跳过记录，用户就会「翻了一页却漏掉几条」。
 */
export function resolvedNextOffset(loaded: number): number {
  if (!Number.isFinite(loaded) || loaded <= 0) return 0;
  return Math.floor(loaded);
}

/**
 * 还有没有更早的记录可以取。
 *
 * `total` 是后端返回的**全量**计数，与本次 offset 无关，所以
 * 「已加载 < total」就是「还有更早的」。
 *
 * #613 R2：还要看 `latestTotal` —— **最新一次响应**带回来的那份计数，比 `total` 新。
 * 为什么需要两份：翻页期间别的会话处理了新记录 → 这张表变长 → 第一页那份 `total`
 * 过期（偏小）→ 「加载更多」按 `total - loaded` 算出 0 → **按钮提前消失**，用户漏看
 * 最后那几条，界面上也没有任何提示（「450 / 450」看着像已经全加载完了）。
 * 取不到新的那份就退回旧的那份；两份都没有 ⇒ 不知道（界面写「—」，不瞎猜）。
 */
export function resolvedMoreHint(args: {
  loaded: number;
  total: number | undefined;
  latestTotal?: number | undefined;
  loadingMore: boolean;
}): { show: boolean; remaining: number; total: number | undefined } {
  const { loaded, total, latestTotal, loadingMore } = args;
  const known =
    latestTotal !== undefined && Number.isFinite(latestTotal)
      ? latestTotal
      : total !== undefined && Number.isFinite(total)
        ? total
        : undefined;
  if (known === undefined) {
    return { show: false, remaining: 0, total: undefined };
  }
  const remaining = Math.max(0, known - loaded);
  return { show: remaining > 0 && !loadingMore, remaining, total: known };
}

/**
 * 把「上一页」与「新取的一页」拼起来，按 track_id 去重。
 *
 * 去重不是可选的：翻页期间若有人处理了一条新记录，它会插到最前面，导致下一页的
 * 起始位置与上一页有一行重叠。重叠时保留**先出现**的那份（先到的那页更新）。
 */
export function appendResolvedPage<T extends { track_id: number }>(prev: T[], next: T[]): T[] {
  const seen = new Set<number>();
  const out: T[] = [];
  for (const row of [...prev, ...next]) {
    if (seen.has(row.track_id)) continue;
    seen.add(row.track_id);
    out.push(row);
  }
  return out;
}
