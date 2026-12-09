/**
 * 缺口清单的分页（#913 / 父单 #1 T80）。
 *
 * 病根：卡片上的数字来自 `/api/libraries/{id}/gaps`（**真实总数**），但点开清单只请求一次
 * `gapsApi.items(id, kind, 200)`，头部显示的还是**已加载条数**。真实库有 7 万首，
 * 「缺封面 / 缺年份」动辄上万条 —— 用户看到「200」，既不知道总数，也没有下一步，
 * 后面的曲目在这条路径上永远看不到（静默截断）。
 *
 * 后端 `/api/libraries/{id}/gaps/{kind}` 早就支持 `offset`（`limit` 被 `clamp(1, 500)`），
 * 缺的只是前端把 offset 用起来。口径与复核页的 `features/review/resolvedPaging.ts` 一致：
 * 第一页 `offset=0`，之后每次 `offset = 已加载行数`，新页**追加**而不是重取。
 *
 * 本文件只放纯判定，组件负责渲染。
 */

/** 一页大小。后端上限 500，这里取 200：与复核页同档，且远低于夹取阈值。 */
export const GAPS_PAGE_SIZE = 200;

/**
 * 下一页的 offset（= 已加载行数）。
 *
 * 用行数而不是「页数 × 每页大小」：翻页期间有人把某条修好了，已加载的那几页会变短，
 * 按页数算会跳过记录，用户就会「翻了一页却漏掉几条」。
 */
export function gapsNextOffset(loaded: number): number {
  if (!Number.isFinite(loaded) || loaded <= 0) return 0;
  return Math.floor(loaded);
}

/**
 * 还有没有没取回来的条目。
 *
 * `total` 取该缺口的**真实总数**（`counts[kind]`），不是已加载条数；取不到（统计请求失败）
 * 就返回 `show: false`，界面不瞎猜 —— 卡片区那时已经给了可重试的失败态。
 */
export function gapsMoreHint(args: {
  loaded: number;
  total: number | undefined;
  loadingMore: boolean;
}): { show: boolean; remaining: number } {
  const { loaded, total, loadingMore } = args;
  if (total === undefined || !Number.isFinite(total)) return { show: false, remaining: 0 };
  const remaining = Math.max(0, total - loaded);
  return { show: remaining > 0 && !loadingMore, remaining };
}

/**
 * 一行的去重键。
 *
 * `orphan_file`（磁盘上有、库里没有）**没有 track 行**，接口按约定给 `track_id = 0`：
 * 只按 `track_id` 去重会把这些文件全部折叠成一条，用户只看到第一个未入库文件。
 */
export function gapRowKey(row: { track_id: number; rel_path: string }): string {
  return row.track_id > 0 ? `t:${row.track_id}` : `p:${row.rel_path}`;
}

/**
 * 把已加载的条目与新取的一页拼起来，按行键去重。
 *
 * 去重不是可选的：缺口是活表，翻页期间有人修好一条，下一页的起始位置就与上一页重叠一行。
 * 重叠时保留**先出现**的那份。
 */
export function appendGapPage<T extends { track_id: number; rel_path: string }>(
  prev: T[],
  next: T[],
): T[] {
  const seen = new Set<string>();
  const out: T[] = [];
  for (const row of [...prev, ...next]) {
    const k = gapRowKey(row);
    if (seen.has(k)) continue;
    seen.add(k);
    out.push(row);
  }
  return out;
}
