import test from "node:test";
import assert from "node:assert/strict";

import { pairComparison } from "../src/features/library/duplicates.ts";

/**
 * #746：组详情里「两版差异」这一块的三种形态。
 *
 * 症状：exact 组里两条记录指向**同一个文件**（`gamma01.m4a` 被收进两条曲目记录），
 * 界面却按「两个副本」去比对，说「除文件本身外没有差异」——那会引导用户删掉其中一个，
 * 而它俩根本不是两份文件。
 *
 * 另外成员明细可能根本不在（旧服务端不发 `members`），此时不能拿空数组去取
 * `[0]`/`[1]`——那正是 `/duplicates` 整页白屏的直接原因。
 *
 * 断言的是**这一块该显示什么**（同一文件 / 不够两条 / 正常两版），不挂 React。
 */

const m = (over = {}) => ({
  track_id: 1,
  rel_path: "lossless/晴天.flac",
  file_size: 1024,
  title: "晴天",
  artist: "周杰伦",
  format: "flac",
  lossless: true,
  ...over,
});

const g = (over = {}) => ({
  key: "exact:1,2",
  count: 2,
  total_bytes: 2048,
  paths: ["lossless/晴天.flac", "lossless/晴天.flac"],
  track_ids: [1, 2],
  members: [m(), m({ track_id: 2 })],
  title: "晴天",
  artist: "周杰伦",
  ...over,
});

test("#746 两条成员指向同一路径 → same-path，不按「两版差异」比对", () => {
  const pair = pairComparison(g({ members: [m(), m({ track_id: 2 })] }));
  assert.equal(pair.kind, "same-path", "同一个文件不是两个副本");
  assert.equal(pair.path, "lossless/晴天.flac");
});

test("#746 成员不足两条 → insufficient（整块不出现，不能取 [0]/[1]）", () => {
  assert.deepEqual(pairComparison(g({ members: [] })), { kind: "insufficient", members: 0 });
  assert.deepEqual(pairComparison(g({ members: [m()] })), { kind: "insufficient", members: 1 });
  assert.deepEqual(
    pairComparison(g({ members: undefined })),
    { kind: "insufficient", members: 0 },
    "缺 members 字段等价于没有成员明细，不得抛",
  );
});

test("#746 两个不同文件 → diff，逐项列出真的不同的地方", () => {
  const pair = pairComparison(
    g({
      members: [
        m(),
        m({
          track_id: 2,
          rel_path: "mp3/晴天.mp3",
          file_size: 1024 * 1024,
          format: "mp3",
          lossless: false,
        }),
      ],
    }),
  );
  assert.equal(pair.kind, "diff");
  const labels = pair.rows.map((r) => r.label);
  assert.ok(labels.includes("格式"), `应列出格式：${labels}`);
  assert.ok(labels.includes("大小"), `应列出大小：${labels}`);
  assert.equal(labels.includes("标题"), false, "标题相同就不该上屏");
});
