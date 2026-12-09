/**
 * 加锁 / 解锁（单曲详情页）：改后端 + 失效锁查询（#976）。
 *
 * 病根：详情页自己的查询键是不带库参数的 `["locks"]`，而库页列表的
 * 「已锁定」徽标（`LibraryPage`）和锁抽屉（`LocksDrawer`）用的是
 * `["locks", <库 id>]`。详情页原先只 `refetch()` 自己那一份，库页那份既没被标脏
 * 也没被重取 ⇒ 返回库页时徽标仍是旧状态，要等该查询 `staleTime`（20s）到期才变。
 * 用户看到的是「锁没加上」或者「解了锁还显示已锁定」。
 *
 * 失效统一用**前缀** `["locks"]`：TanStack Query 的 `invalidateQueries` 默认按前缀
 * 匹配，一次就覆盖 `["locks"]` 与 `["locks", <库 id>]`，详情页 / 库页 / 锁抽屉三处同时变。
 *
 * 本文件不依赖 React，用例不必挂渲染树。
 */

import type { QueryClient } from "@tanstack/react-query";

/** 锁查询的键前缀：两类键（不带库参数 / 带库参数）都在它下面。 */
export const LOCKS_QUERY_PREFIX = ["locks"] as const;

/** 把锁相关查询全部标脏：活跃的立即重取，非活跃的回挂载时重取。 */
export async function invalidateLockQueries(
  qc: Pick<QueryClient, "invalidateQueries">,
): Promise<void> {
  await qc.invalidateQueries({ queryKey: LOCKS_QUERY_PREFIX });
}

/** 锁的作用目标：曲目级（整首）或字段级（`<曲目id>:<字段>`）。 */
export type LockTarget =
  | { scope: "track"; trackId: number }
  | { scope: "field"; trackId: number; field: string };

/** 后端 `target_key` 的编码：曲目级就是曲目 id，字段级是 `<曲目id>:<字段>`。 */
export function lockTargetKey(target: LockTarget): string {
  return target.scope === "track" ? String(target.trackId) : `${target.trackId}:${target.field}`;
}

export type LockChangeDeps = {
  create: (kind: string, scope: string, target: string) => Promise<unknown>;
  release: (id: number, owner?: string) => Promise<unknown>;
  /** 成功后必须失效锁查询（见文件头）。 */
  invalidate: () => Promise<void>;
};

/**
 * 有 `currentLockId` 就解这把锁，没有就新建一把业务锁；成功后失效锁查询。
 * 失败时**不**失效（后端没变，缓存仍是对的），异常原样上抛给调用方报错。
 */
export async function changeLock(
  deps: LockChangeDeps,
  target: LockTarget,
  currentLockId?: number,
): Promise<"locked" | "unlocked"> {
  let outcome: "locked" | "unlocked";
  if (currentLockId === undefined) {
    await deps.create("business", target.scope, lockTargetKey(target));
    outcome = "locked";
  } else {
    await deps.release(currentLockId);
    outcome = "unlocked";
  }
  await deps.invalidate();
  return outcome;
}
