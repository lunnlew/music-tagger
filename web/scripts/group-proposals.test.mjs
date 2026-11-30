import test from "node:test";
import assert from "node:assert/strict";
import { groupProposals } from "../src/features/review/groupProposals.ts";

/** 最小条目：分组逻辑只用到 track_id / album_key / current.album。 */
const item = (track_id, album_key, album) => ({
  track_id,
  risk: 0,
  current: { title: "", artist: "", album },
  proposals: [],
  album_key,
});

/** 只保留比较分组结果需要的键、条目 id 与专辑名。 */
const shape = (groups) =>
  groups.map((g) => [g.key, g.items.map((p) => p.track_id), g.album]);

/** parity 基准必须来自原生 Object.groupBy；缺失时立即失败，避免 fallback 与 fallback 自比而假绿。 */
function assertNativeBaseline() {
  assert.equal(typeof Object.groupBy, "function", "parity 基准必须来自原生 Object.groupBy；运行时缺少它时应失败，而不是让 fallback 与 fallback 自比较");
}

test("same album key groups together, different album splits, null stays single", () => {
  const groups = groupProposals(
    [
      item(1, "周杰伦\x1f叶惠美", "叶惠美"),
      item(2, "周杰伦\x1f叶惠美", "叶惠美"),
      item(3, "周杰伦\x1f七里香", "七里香"),
      item(4, null, ""),
      item(5, null, ""),
    ],
    "未知专辑",
  );

  assert.deepEqual(
    groups.map((g) => g.items.map((p) => p.track_id)),
    [[1, 2], [3], [4], [5]],
    "同专辑合并；不同专辑与无专辑各自成组",
  );
  assert.equal(groups[0].album, "叶惠美");
  assert.equal(groups[3].album, "未知专辑");
});

test("grouping preserves first-seen (risk-sorted) order", () => {
  // 调用方已按风险降序排列：高危专辑 B 先出现，随后是专辑 A，再回到 B。
  const groups = groupProposals(
    [
      item(1, "k-B", "B"),
      item(2, "k-A", "A"),
      item(3, "k-B", "B"),
    ],
    "未知专辑",
  );
  assert.deepEqual(
    groups.map((g) => g.key),
    ["k-B", "k-A"],
    "分组后仍按首次出现（风险最高）的专辑在前",
  );
  assert.deepEqual(groups[0].items.map((p) => p.track_id), [1, 3]);
});

test("falls back to Map grouping when Object.groupBy is unavailable", () => {
  const items = [
    item(1, "周杰伦\x1f叶惠美", "叶惠美"),
    item(2, "周杰伦\x1f叶惠美", "叶惠美"),
    item(3, "周杰伦\x1f七里香", "七里香"),
    item(4, null, ""),
    item(5, null, ""),
  ];

  // 基准必须来自原生 Object.groupBy；缺失时立即失败，避免 fallback 与 fallback 自比而假绿。
  assertNativeBaseline();

  // 现代运行时的原生结果作为基准：键、条目与专辑名都要一致。
  const expected = shape(groupProposals(items, "未知专辑"));

  // 模拟缺少 Object.groupBy 的旧 WebView（WKWebView / WebKitGTK）。
  const originalGroupBy = globalThis.Object.groupBy;
  try {
    globalThis.Object.groupBy = undefined;
    const fallback = shape(groupProposals(items, "未知专辑"));
    assert.deepEqual(
      fallback,
      expected,
      "回退分组必须与原生 Object.groupBy 的键/条目/专辑完全一致",
    );
  } finally {
    globalThis.Object.groupBy = originalGroupBy;
  }
});

test("integer-like keys enumerate numerically in fallback like native Object.groupBy", () => {
  const items = [
    item(1, "9", "Album 9"),
    item(2, "10", "Album 10"),
    item(3, "2", "Album 2"),
    item(4, "10", "Album 10"),
    item(5, "z-last", "Album Z"),
  ];

  // 基准必须来自原生 Object.groupBy；缺失时立即失败，避免 fallback 与 fallback 自比而假绿。
  assertNativeBaseline();

  // 原生 Object.entries 先按数值升序列出整数样式键，其余键保持首次出现顺序。
  const native = shape(groupProposals(items, "未知专辑"));
  assert.deepEqual(
    native.map(([key]) => key),
    ["2", "9", "10", "z-last"],
  );

  const originalGroupBy = globalThis.Object.groupBy;
  try {
    globalThis.Object.groupBy = undefined;
    assert.deepEqual(
      shape(groupProposals(items, "未知专辑")),
      native,
      "回退分组的整数样式键顺序必须与原生一致",
    );
  } finally {
    globalThis.Object.groupBy = originalGroupBy;
  }
});
