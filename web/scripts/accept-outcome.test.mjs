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

// 迭代 11 / P1-2：交互式接受与全部接受走同一道闸门。部分写入时被分级/置信度
// 拦下的字段留在复核队列，不能被 mark-accepted 一起抹掉。
test("partial write with a gate-blocked field is not treated as fully accepted", () => {
  const cases = [
    "policy:L1_fill_only",
    "policy:below_floor:0.90",
    "policy:ambiguous",
    "policy:L0",
    "low_confidence",
    "no_confidence",
  ];
  for (const reason of cases) {
    assert.equal(
      acceptSucceeded({
        outcome: "written",
        skipped: [{ field: "title", reason }],
      }),
      false,
      `${reason} 留下的字段应仍在复核队列`,
    );
  }
});

// 纯字段锁跳过的部分写入与「全部接受」同一口径：字段锁是「不要改这个字段」，
// 不产生复核提案，仍按已接受处理。
test("partial write skipped only by a field lock still counts as accepted", () => {
  assert.equal(
    acceptSucceeded({
      outcome: "written",
      skipped: [{ field: "title", reason: "locked:field" }],
    }),
    true,
  );
  assert.equal(
    acceptSucceeded({ outcome: "skipped", skipped: [{ field: "title", reason: "locked:field" }] }),
    false,
    "整条 skipped 一律不算已接受",
  );
});
