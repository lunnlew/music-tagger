import test from "node:test";
import assert from "node:assert/strict";
import { acceptSucceeded } from "../src/features/review/acceptTargets.ts";

/**
 * #1018：手动接受只有在写入真的落库后才能 mark-accepted。
 *
 * `skipped` 表示字段锁/引擎锁/分级把这次写入拦下；继续标记会让建议
 * 从队列消失、实际一个字节没写。`null` 表示没有发写入请求（无实质改动）。
 */
test("skipped write must not be treated as accepted", () => {
  assert.equal(acceptSucceeded({ outcome: "skipped" }), false);
});

test("written / noop / no request are accepted", () => {
  assert.equal(acceptSucceeded({ outcome: "written" }), true);
  assert.equal(acceptSucceeded({ outcome: "noop" }), true);
  assert.equal(acceptSucceeded(null), true);
  assert.equal(acceptSucceeded(undefined), true);
});
