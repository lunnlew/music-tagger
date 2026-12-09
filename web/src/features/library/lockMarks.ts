/**
 * 库页列表的「已锁定」标识（tasks/todo.md S0-2「列表锁定标识」）。
 *
 * 病根：锁只在「已锁定」抽屉和单曲详情页可见。用户在几万首的列表里
 * 没法判断某一首为什么没被自动改写，要逐首点进去才知道它被锁了。
 *
 * 判定口径（与锁管理台、写入侧同一套）：
 * - `scope` 为 `track` / `field` 的业务锁只作用到一首曲目。`locksApi.list`
 *   返回的 `track_id` 已把 `field` 的 `<曲目id>:<字段>` 解析回曲目；
 *   `targetTrackId` 再兜一层（后端没 JOIN 到 track 时从 target_key 解析）。
 * - `scope=library` 的锁整库生效 ⇒ 列表每一行都该标。
 * - `scope` 为 `dir` / `album` 的锁要知道行属于哪个目录/专辑，列表行拿不到
 *   这层归属，**不在行上标**（标错比不标更糟；它们仍在抽屉里看得到）。
 *
 * 本文件只放纯函数，不依赖 React / 请求，用例不必挂 React。
 */

import { targetTrackId, type LockLike } from "./lockConsole";

/** 逐行锁定的曲目 id 集合：只认 track / field 两种作用域。 */
export function lockedTrackIds(items: readonly LockLike[] | undefined | null): Set<number> {
  const out = new Set<number>();
  for (const lock of items ?? []) {
    if (lock.scope !== "track" && lock.scope !== "field") continue;
    const id = targetTrackId(lock);
    if (id !== null) out.add(id);
  }
  return out;
}

/**
 * 整个库是否被锁住（`scope=library` 且 target_key 就是当前库 id）。
 *
 * 别的库的库级锁不算——抽屉按库过滤时本来就不会显示它们，
 * 列表也不该因为它们给每一行都挂标识。
 */
export function libraryIsLocked(
  items: readonly LockLike[] | undefined | null,
  libraryId: number | null | undefined,
): boolean {
  if (libraryId === null || libraryId === undefined) return false;
  return (items ?? []).some(
    (lock) => lock.scope === "library" && String(lock.target_key ?? "") === String(libraryId),
  );
}

/** 这一行要不要显示「已锁定」：库级锁整库生效，否则看逐行集合。 */
export function isLockedTrack(
  id: number,
  lockedIds: ReadonlySet<number> | undefined | null,
  libraryLocked = false,
): boolean {
  if (libraryLocked) return true;
  return lockedIds ? lockedIds.has(id) : false;
}
