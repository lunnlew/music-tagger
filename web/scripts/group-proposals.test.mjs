import test from "node:test";
import assert from "node:assert/strict";
import { groupProposals } from "../src/features/review/groupProposals.ts";

/** 最小条目：分组逻辑只用到 track_id / album_key / current.album（risk 可选，默认 0）。 */
const item = (track_id, album_key, album, risk = 0) => ({
  track_id,
  risk,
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

test("accepted #154 tradeoff (分组优先): same-album aggregation moves A70(0.70) before B80(0.80)", () => {
  // #154 裁决（选项 1，分组优先）：同专辑条目聚成一组、共享「接受整张专辑」按钮，
  // 因此跨组不保证严格全局风险序。输入按风险降序 A(.90) / B(.80) / A(.70) 进来，
  // 两条 A 被聚成一组后展开序变成 A90, A70, B80 —— 低风险的 A70 明确排在高风险的
  // B80 之前，这是被接受的取舍，此测试显式锁定它。
  const groups = groupProposals(
    [
      item("A90", "k-A", "A", 0.9),
      item("B80", "k-B", "B", 0.8),
      item("A70", "k-A", "A", 0.7),
    ],
    "未知专辑",
  );

  assert.deepEqual(
    groups.map((g) => [g.key, g.items.map((p) => p.track_id)]),
    [
      ["k-A", ["A90", "A70"]],
      ["k-B", ["B80"]],
    ],
    "#154 分组优先取舍：同专辑聚合为 A:[A90,A70]、B:[B80] 两组",
  );
  assert.deepEqual(
    groups[0].items.map((p) => p.risk),
    [0.9, 0.7],
    "组内保持风险降序（调用方已排序 + 分桶保序）",
  );
  const flattened = groups.flatMap((g) => g.items.map((p) => p.track_id));
  assert.deepEqual(
    flattened,
    ["A90", "A70", "B80"],
    "#154 分组优先取舍：展开序为 A90,A70,B80，跨组不保证严格全局风险序",
  );
  assert.ok(
    flattened.indexOf("A70") < flattened.indexOf("B80"),
    "#154 分组优先取舍：低风险的 A70(0.70) 明确位于高风险的 B80(0.80) 之前",
  );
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

test("fallback keeps numeric keys ≥ 2^32-1 in insertion order like native Object.entries", () => {
  // ECMAScript 里只有「规范数字串且数值 ≤ 2^32-2」才是数组索引（array index），
  // Object.entries 只把这类键按数值升序前置；2^32-1 及以上的规范数字串仍是普通字符串键，
  // 与其余键一样保持插入顺序。回退路径必须复刻这条边界。
  const items = [
    item(1, "4294967296", "Album 2^32"),
    item(2, "7", "Album 7"),
    item(3, "4294967295", "Album 2^32-1"),
    item(4, "4294967294", "Album 2^32-2"),
    item(5, "4294967296", "Album 2^32"),
    item(6, "z-last", "Album Z"),
  ];

  // 基准必须来自原生 Object.groupBy；缺失时立即失败，避免 fallback 与 fallback 自比而假绿。
  assertNativeBaseline();

  // 原生 Object.entries：数组索引键（"7"、"4294967294"）按数值升序前置；
  // "4294967296"、"4294967295" 不是数组索引，与 "z-last" 一起保持首次出现顺序。
  const native = shape(groupProposals(items, "未知专辑"));
  assert.deepEqual(
    native.map(([key]) => key),
    ["7", "4294967294", "4294967296", "4294967295", "z-last"],
    "原生枚举顺序：数组索引键数值升序前置，2^32-1 及以上保持插入顺序",
  );

  const originalGroupBy = globalThis.Object.groupBy;
  try {
    globalThis.Object.groupBy = undefined;
    assert.deepEqual(
      shape(groupProposals(items, "未知专辑")),
      native,
      "回退分组在 2^32-2 边界上必须与原生 Object.groupBy 的键顺序完全一致",
    );
  } finally {
    globalThis.Object.groupBy = originalGroupBy;
  }
});
