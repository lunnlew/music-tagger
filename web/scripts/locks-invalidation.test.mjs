import test from "node:test";
import assert from "node:assert/strict";
import { QueryClient } from "@tanstack/react-query";
import {
  changeLock,
  invalidateLockQueries,
  lockTargetKey,
} from "../src/features/track/lockChange.ts";

/**
 * #976：单曲详情页加 / 解锁后，库页列表的「已锁定」徽标要立刻跟着变。
 *
 * 用户可见后果：徽标滞后 20 秒 ⇒ 用户以为锁没加上（再去点一次），
 * 或者解了锁仍然显示「已锁定」（以为自动流程还在跳过这首）。
 *
 * 这里钉两件事：
 * 1. 失效用**前缀** `["locks"]`，一次覆盖详情页自己那份 `["locks"]` 与
 *    库页 / 锁抽屉那份 `["locks", <库 id>]`；不误伤别的查询。
 * 2. 加 / 解锁的动作口径（create vs release 的实参、失败不失效）。
 * 页面点击到这两个函数之间的接线由人工核对 diff（与 `timeline-origin` 同一做法）。
 */

const fakeDeps = (overrides = {}) => {
  const calls = [];
  return {
    calls,
    deps: {
      create: async (...args) => {
        calls.push(["create", ...args]);
        if (overrides.createThrows) throw new Error("HTTP 500");
        return { ok: true };
      },
      release: async (...args) => {
        calls.push(["release", ...args]);
        if (overrides.releaseThrows) throw new Error("HTTP 409");
        return undefined;
      },
      invalidate: async () => {
        calls.push(["invalidate"]);
      },
    },
  };
};

test("前缀失效同时覆盖不带库参数与带库参数两种锁键", async () => {
  const qc = new QueryClient();
  qc.setQueryData(["locks"], { items: [] });
  qc.setQueryData(["locks", 7], { items: [] });
  qc.setQueryData(["tracks"], { rows: [] });

  await invalidateLockQueries(qc);

  assert.equal(qc.getQueryState(["locks"])?.isInvalidated, true, "详情页自己那份要变脏");
  assert.equal(qc.getQueryState(["locks", 7])?.isInvalidated, true, "库页 / 锁抽屉那份要变脏");
  assert.equal(qc.getQueryState(["tracks"])?.isInvalidated, false, "不该误伤别的查询");
});

test("只重取自己那份（旧做法）不会让库页那份变脏", async () => {
  const qc = new QueryClient();
  qc.setQueryData(["locks", 7], { items: [] });

  // 旧实现是 `lockQ.refetch()`：只重取了不带库参数的 ["locks"]。
  await qc.fetchQuery({ queryKey: ["locks"], queryFn: async () => ({ items: [] }) });
  assert.equal(
    qc.getQueryState(["locks", 7])?.isInvalidated,
    false,
    "旧做法下库页那份仍是新鲜的 —— 这就是徽标滞后 20s 的病根",
  );

  await invalidateLockQueries(qc);
  assert.equal(qc.getQueryState(["locks", 7])?.isInvalidated, true);
});

test("加锁：create 用 business + 曲目 id，成功后失效锁查询", async () => {
  const { calls, deps } = fakeDeps();
  const outcome = await changeLock(deps, { scope: "track", trackId: 42 });
  assert.equal(outcome, "locked");
  assert.deepEqual(calls, [
    ["create", "business", "track", "42"],
    ["invalidate"],
  ]);
});

test("解锁：按锁 id release，成功后失效锁查询", async () => {
  const { calls, deps } = fakeDeps();
  const outcome = await changeLock(deps, { scope: "track", trackId: 42 }, 9);
  assert.equal(outcome, "unlocked");
  assert.deepEqual(calls, [
    ["release", 9],
    ["invalidate"],
  ]);
});

test("字段锁的 target_key 是 <曲目id>:<字段>", async () => {
  assert.equal(lockTargetKey({ scope: "track", trackId: 42 }), "42");
  assert.equal(lockTargetKey({ scope: "field", trackId: 42, field: "album" }), "42:album");

  const { calls, deps } = fakeDeps();
  await changeLock(deps, { scope: "field", trackId: 42, field: "album" });
  assert.deepEqual(calls, [
    ["create", "business", "field", "42:album"],
    ["invalidate"],
  ]);
});

test("后端失败时不失效、异常原样上抛（缓存仍与后端一致）", async () => {
  const { calls, deps } = fakeDeps({ createThrows: true });
  await assert.rejects(() => changeLock(deps, { scope: "track", trackId: 42 }), /HTTP 500/);
  assert.deepEqual(calls, [["create", "business", "track", "42"]]);

  const unlock = fakeDeps({ releaseThrows: true });
  await assert.rejects(() => changeLock(unlock.deps, { scope: "track", trackId: 42 }, 3), /HTTP 409/);
  assert.deepEqual(unlock.calls, [["release", 3]]);
});
