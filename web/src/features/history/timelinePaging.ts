/**
 * 全库写入时间线的分页（#939 / 父单 #1）。
 *
 * 病根：历史页的时间线只请求一次 `GET /api/versions?limit=200`，底部写着
 * 「共 N 条记录，这里只显示最近 200 条」，但**没有任何出口能看第 200 条以前**。
 * 真实库（7 万首、自动刮削持续写入）的 `tag_version` 行数远超 200 ——
 * 用户想查「上周谁改了什么」只能看到最近那个窗口。
 *
 * 后端 `/api/versions` 早就支持 `offset`，响应里也已经给了 `total`
 * （`crates/mt-server/src/routes/history.rs`，`limit` 被 `clamp(1, MAX_LIMIT = 200)`），
 * 缺的只是前端把 `offset` 用起来。口径与缺口清单（`lib/gapsList.ts`）、
 * 复核页（`features/review/resolvedPaging.ts`）一致：第一页 `offset=0`，
 * 之后每次 `offset = 已加载行数`，新页**追加**而不是重取。
 *
 * 本文件只放纯判定，组件负责渲染。
 */

/** 一页大小。后端 `MAX_LIMIT` 就是 200，取满一页（比它小只是多几次往返）。 */
export const HISTORY_PAGE_SIZE = 200;

/**
 * 下一页的 offset（= 已加载行数）。
 *
 * 用行数而不是「页数 × 每页大小」：翻页期间若有曲目被删、版本行随之变化，
 * 已加载的那几页可能变短，按页数算会跳过记录 —— 用户就会「翻了一页却漏掉几条」。
 */
export function historyNextOffset(loaded: number): number {
  if (!Number.isFinite(loaded) || loaded <= 0) return 0;
  return Math.floor(loaded);
}

/**
 * 还有没有没取回来的记录。
 *
 * `total` 取接口给的**全库总数**，不是已加载条数；拿不到（第一页还没回来）就返回
 * `show: false`，界面不瞎猜。`loaded === total` 时同样不给按钮 —— 多一句「还有 0 条」
 * 只会让人以为没点干净。
 */
export function historyMoreHint(args: {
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
 * 一行的去重键：版本 id 在 `tag_version` 里唯一。
 *
 * 去重不是可选的：时间线按 `id DESC` 分页，翻页期间若又发生了新的写入，
 * 「最近 N 条」整段右移，第二页的起点就会与第一页重叠 —— 不去重会看到重复行。
 */
export function timelineRowKey(row: { version_id: number }): string {
  return `v:${row.version_id}`;
}

/**
 * 把已加载的时间线与新取的一页拼起来，按版本 id 去重。
 *
 * 重叠时保留**先出现**的那份（第一页离「现在」更近，顺序以它为准）。
 */
export function appendTimelinePage<T extends { version_id: number }>(prev: T[], next: T[]): T[] {
  const seen = new Set<string>();
  const out: T[] = [];
  for (const row of [...prev, ...next]) {
    const k = timelineRowKey(row);
    if (seen.has(k)) continue;
    seen.add(k);
    out.push(row);
  }
  return out;
}
