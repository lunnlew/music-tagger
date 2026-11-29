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
