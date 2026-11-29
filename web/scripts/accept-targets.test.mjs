import test from "node:test";
import assert from "node:assert/strict";
import { selectAcceptable } from "../src/features/review/acceptTargets.ts";

/** 最小条目：选择器只用到 track_id / score / proposals。 */
const item = (track_id, score, changes = 1) => ({
  track_id,
  score,
  proposals: Array.from({ length: changes }, (_, i) => ({
    field: `f${i}`,
    from: "old",
    to: "new",
    script_only: false,
  })),
});

const hasChanges = (p) => p.proposals.length > 0;

test("group accept includes suggestions without confidence just like accept-all", () => {
  const items = [item(1, null), item(2, 0.95)];
  assert.deepEqual(
    selectAcceptable(items, new Set(), hasChanges).map((p) => p.track_id),
    [1, 2],
    "手动接受不看置信度；整张专辑不得静默丢掉文本兜底建议",
  );
});

test("handled rows and rows without real changes are excluded from both accept paths", () => {
  const items = [item(1, 0.9), item(2, 0.4), item(3, 0.99, 0)];
  assert.deepEqual(
    selectAcceptable(items, new Set([2]), hasChanges).map((p) => p.track_id),
    [1],
    "已处理项与无实质改动项不重复接受",
  );
});

test("selector keeps the incoming global risk order", () => {
  const items = [item(7, 0.8), item(3, 0.99), item(9, 0.5)];
  assert.deepEqual(
    selectAcceptable(items, new Set(), hasChanges).map((p) => p.track_id),
    [7, 3, 9],
  );
});
