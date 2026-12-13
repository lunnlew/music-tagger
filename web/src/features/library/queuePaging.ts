/**
 * 曲库内联复核队列的分页口径（#1020）。
 *
 * 后端 `GET /api/scrape/proposals` 的 `limit` 被 `review.queue_max` 夹住
 * （默认 200），所以不能靠「把 limit 调大」翻到第 201 条；必须用 offset。
 * 这里只做两件纯事：把多页拼起来并按 track_id 去重、算出下一页 offset。
 */

export function mergeProposalPages<T extends { track_id: number }>(
  pages: readonly { items: readonly T[] }[],
): T[] {
  const seen = new Set<number>();
  const out: T[] = [];
  for (const page of pages) {
    for (const item of page.items) {
      if (seen.has(item.track_id)) continue;
      seen.add(item.track_id);
      out.push(item);
    }
  }
  return out;
}

/** 下一页从「已取行数」开始；没有更多时返回 undefined（React Query 停止翻页）。 */
export function nextQueueOffset(last: {
  offset: number;
  items: readonly unknown[];
  has_more: boolean;
}): number | undefined {
  return last.has_more ? last.offset + last.items.length : undefined;
}
