/**
 * 批量刮削分批与汇总（#489 验收 2）。
 *
 * 钉住的是行为：16 首必须处理 16 首，不多不少；锁定项不占批次名额。
 * 旧实现 `selected.slice(0, 10)` 会让「选中 16、处理 10」通过——这里直接
 * 对切块结果求并集与总长，不看源码文本。
 */
import assert from "node:assert/strict";
import { test } from "node:test";
import {
  planScrapeBatches,
  summarizeScrapeRuns,
  SCRAPE_BATCH_MAX,
} from "../src/features/library/scrapeBatchPlan.ts";

const ids = (n) => Array.from({ length: n }, (_, i) => i + 1);
const flatten = (batches) => batches.flat();
/** 造一块「全部有建议且写成功」的结果。 */
const okRun = (sent, applied) => ({
  sent,
  items: sent.map((id) => ({ track_id: id, ok: true, proposals: [{ field: "title" }] })),
  applied,
  failed: 0,
});

test("16 首切成 10+6，全部覆盖且不重不漏", () => {
  const plan = planScrapeBatches(ids(16), new Set());
  assert.equal(plan.ids.length, 16);
  assert.deepEqual(
    plan.batches.map((b) => b.length),
    [10, 6],
    "16 首应为 10+6 两块",
  );
  assert.deepEqual(flatten(plan.batches), ids(16), "合起来必须正好是全部 16 首，顺序不变");
  assert.equal(plan.lockedCount, 0);
});

test("恰好 10 首只发一块，不多发空请求", () => {
  const plan = planScrapeBatches(ids(10), new Set());
  assert.equal(plan.batches.length, 1);
  assert.deepEqual(plan.batches[0], ids(10));
});

test("0 首不产生空批次", () => {
  const plan = planScrapeBatches([], new Set());
  assert.deepEqual(plan.batches, []);
  assert.deepEqual(plan.ids, []);
});

test("锁定项先剔除再切块：锁 3 首后剩下的 11 首仍能全部处理", () => {
  // 反例（旧实现同类错误）：先 slice(0,10) 再剔锁 → 只处理 7 首，且第 11–14 首被静默丢弃。
  const selected = ids(14);
  const locked = new Set(["2", "5", "9"]);
  const plan = planScrapeBatches(selected, locked);
  assert.equal(plan.ids.length, 11);
  assert.equal(plan.lockedCount, 3);
  assert.deepEqual(
    flatten(plan.batches),
    selected.filter((id) => !locked.has(String(id))),
    "剔除锁定项后剩下的 11 首必须全部出现在批次里",
  );
  assert.deepEqual(
    plan.batches.map((b) => b.length),
    [10, 1],
  );
});

test("非正数上限直接报错，不静默退化成单批", () => {
  assert.throws(() => planScrapeBatches(ids(3), new Set(), 0), RangeError);
  assert.throws(() => planScrapeBatches(ids(3), new Set(), -2), RangeError);
  assert.throws(() => planScrapeBatches(ids(3), new Set(), Number.NaN), RangeError);
});

test("上限与服务端 MAX 一致（10），改了这里就要改后端", () => {
  assert.equal(SCRAPE_BATCH_MAX, 10);
});

test("两块全部有建议并写成功：applied=16，skipped=0", () => {
  const runs = [okRun(ids(10), 10), okRun(ids(6).map((i) => i + 10), 6)];
  const s = summarizeScrapeRuns(runs, 16);
  assert.deepEqual(s, { applied: 16, skipped: 0, failed: 0, planned: 16, processed: 16 });
});

test("无建议 / ok=false 计 skipped，不冒充 applied", () => {
  const runs = [
    {
      sent: [1, 2, 3],
      items: [
        { track_id: 1, ok: true, proposals: [{ field: "title" }] },
        { track_id: 2, ok: true, proposals: [] },
        { track_id: 3, ok: false, proposals: [] },
      ],
      applied: 1,
      failed: 0,
    },
  ];
  const s = summarizeScrapeRuns(runs, 3);
  assert.equal(s.applied, 1);
  assert.equal(s.skipped, 2);
  assert.equal(s.processed, 3);
});

test("停止时只跑了第一块：processed=10，plan 仍是 16（界面据此说还有 6 首没处理）", () => {
  const s = summarizeScrapeRuns([okRun(ids(10), 10)], 16);
  assert.equal(s.applied, 10);
  assert.equal(s.processed, 10);
  assert.equal(s.planned, 16);
  // 未跑到的第二块不该被算成「跳过」——它们是「未处理」，由界面用 planned - processed 表达。
  assert.equal(s.skipped, 0);
});

test("服务端少返回曲目时按 sent 差补 skipped，不产生负数或虚高 applied", () => {
  const run = {
    sent: [1, 2, 3, 4],
    items: [{ track_id: 1, ok: true, proposals: [{ field: "title" }] }],
    applied: 1,
    failed: 0,
  };
  const s = summarizeScrapeRuns([run], 4);
  assert.equal(s.applied, 1);
  assert.equal(s.skipped, 3, "发出去但没回来的 3 首计 skipped");
  assert.equal(s.processed, 1);
});

test("一块都没跑成（异常）：applied=0，不虚报", () => {
  const s = summarizeScrapeRuns([], 10);
  assert.deepEqual(s, { applied: 0, skipped: 0, failed: 0, planned: 10, processed: 0 });
});

test("写入失败单独计 failed，不混进 skipped", () => {
  const items = [
    { track_id: 1, ok: true, proposals: [{ field: "title" }] },
    { track_id: 2, ok: true, proposals: [{ field: "title" }] },
  ];
  const s = summarizeScrapeRuns([{ sent: [1, 2], items, applied: 1, failed: 1 }], 2);
  assert.equal(s.applied, 1);
  assert.equal(s.failed, 1);
  assert.equal(s.skipped, 0);
});
