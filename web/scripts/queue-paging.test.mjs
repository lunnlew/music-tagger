import test from "node:test";
import assert from "node:assert/strict";
import {
  mergeProposalPages,
  nextQueueOffset,
} from "../src/features/library/queuePaging.ts";

const row = (track_id) => ({ track_id, score: 0.9 });

test("queue pages are concatenated in order and deduped by track_id", () => {
  const pages = [
    { items: [row(1), row(2)] },
    { items: [row(2), row(3)] }, // 翻页期间新增/删除可能让边界重复
    { items: [row(4)] },
  ];
  assert.deepEqual(
    mergeProposalPages(pages).map((r) => r.track_id),
    [1, 2, 3, 4],
  );
});

test("next offset uses raw loaded rows, not page count", () => {
  assert.equal(
    nextQueueOffset({ offset: 0, items: [row(1), row(2)], has_more: true }),
    2,
  );
  assert.equal(
    nextQueueOffset({ offset: 200, items: [row(1)], has_more: true }),
    201,
  );
});

test("no next page when the server says has_more=false", () => {
  assert.equal(
    nextQueueOffset({ offset: 200, items: [row(1)], has_more: false }),
    undefined,
  );
});
