import test from "node:test";
import assert from "node:assert/strict";

/**
 * #931：编码体检页「执行修复」只在页头给汇总数字，清单每行看不出这一条写没写进去。
 *
 * 这条钉住两层（都只断行为，不读源码文本）：
 * - `runFixAll` 的逐条回调：每条恰好回调一次、顺序 = 计划顺序、失败条目不中断；
 * - `receiptByRow`：回执按 `track_id:field` 建索引，同一首曲目的不同字段互不覆盖。
 */

const mod = await import("../src/lib/encodingFix.ts");

const job = (track_id, field = "title") => ({ track_id, field, from: `from${track_id}`, to: `to${track_id}` });

test("逐条回调：每条恰好一次，顺序与计划一致", async () => {
  const jobs = [job(3), job(1), job(2)];
  const seen = [];
  await mod.runFixAll(
    jobs,
    async () => {},
    (r) => seen.push(`${r.job.track_id}:${r.job.field}:${r.ok ? "ok" : "fail"}`),
  );
  assert.deepEqual(seen, ["3:title:ok", "1:title:ok", "2:title:ok"]);
});

test("失败条目照样回调且不中断后面的条目", async () => {
  const jobs = [job(1), job(2), job(3)];
  const seen = [];
  const run = await mod.runFixAll(
    jobs,
    async (j) => {
      if (j.track_id === 2) throw new Error("只读模式");
    },
    (r) => seen.push(`${r.job.track_id}:${r.ok ? "ok" : "fail"}`),
  );
  assert.deepEqual(seen, ["1:ok", "2:fail", "3:ok"], "失败那一条也要有回执，后面的继续");
  assert.deepEqual(run, { total: 3, ok: 2, fail: 1 });
});

test("不传回调也能用：返回值形状不变", async () => {
  const run = await mod.runFixAll([job(1), job(2)], async () => {});
  assert.deepEqual(run, { total: 2, ok: 2, fail: 0 });
});

test("回执按 track_id:field 索引：同一首曲目的 title / album 不互相覆盖", async () => {
  const results = [
    { job: job(7, "title"), ok: true },
    { job: job(7, "album"), ok: false },
    { job: job(8, "title"), ok: false },
  ];
  assert.deepEqual(mod.receiptByRow(results), {
    "7:title": "ok",
    "7:album": "fail",
    "8:title": "fail",
  });
});

test("回执行数 = 提交条数，ok 数与 runFixAll 的计数一致", async () => {
  const jobs = Array.from({ length: 12 }, (_, i) => job(i + 1));
  const results = [];
  const run = await mod.runFixAll(
    jobs,
    async (j) => {
      if (j.track_id % 4 === 0) throw new Error("文件不可写");
    },
    (r) => results.push(r),
  );
  const receipt = mod.receiptByRow(results);
  assert.equal(Object.keys(receipt).length, 12);
  assert.equal(Object.values(receipt).filter((v) => v === "ok").length, run.ok);
  assert.equal(Object.values(receipt).filter((v) => v === "fail").length, run.fail);
});

test("没有提交任何条目：回执为空（页面上不出现任何结果徽标）", () => {
  assert.deepEqual(mod.receiptByRow([]), {});
});
