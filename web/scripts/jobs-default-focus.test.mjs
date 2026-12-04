import test from "node:test";
import assert from "node:assert/strict";

/**
 * #498 验收 1：任务中心默认选中「当前最该看的任务」。
 *
 * 现场：建库后最新一条是刚建的空扫描任务，页面默认选中它，首屏四个指标全是
 * 「无结果」——用户读到的结论是「什么都没跑过」，其实上一条刮削刚跑完。
 *
 * 规则（`jobResume.ts`）：
 *   运行中/排队 → 最近一条**有结果**的 → 最新一条。
 * 这里用真实 `pickFocusJob` 求值，不读源码文本。
 */

const mod = await import("../src/features/jobs/jobResume.ts");

/** 造一条任务行：列表顺序＝后端返回顺序（新→旧）。 */
const job = (id, status, kind, report) => ({
  id,
  status,
  kind,
  payload: report === undefined ? null : JSON.stringify({ report }),
});

test("pickFocusJob 存在，且空列表返回 null", () => {
  assert.equal(typeof mod.pickFocusJob, "function", "任务中心必须有默认选中规则 pickFocusJob");
  assert.equal(mod.pickFocusJob([]), null);
});

test("有运行中的任务时选它，不选最新一条", () => {
  const jobs = [
    job(30, "done", "scan", { audio: 16, added: 2, unchanged: 14 }),
    job(29, "running", "scrape", null),
    job(28, "done", "scrape", { applied: 5 }),
  ];
  assert.equal(mod.pickFocusJob(jobs)?.id, 29);
});

test("没有运行中的任务时，跳过还没出报告的最新一条", () => {
  // 30 是刚建的空扫描（没有 payload），29 才是刚跑完、有结果的刮削
  const jobs = [
    job(30, "done", "scan", undefined),
    job(29, "done", "scrape", { applied: 5, failed: 0 }),
    job(28, "done", "scan", { audio: 16 }),
  ];
  assert.equal(mod.pickFocusJob(jobs)?.id, 29);
});

test("最新一条就有结果时，仍然选最新一条", () => {
  const jobs = [
    job(30, "done", "scan", { audio: 16, added: 3 }),
    job(29, "done", "scrape", { applied: 5 }),
  ];
  assert.equal(mod.pickFocusJob(jobs)?.id, 30);
});

test("「结果为零」也算有结果，不跳过", () => {
  // 跑完了但一首没匹配上：0 是结论，不能当成「没跑过」被跳过
  const jobs = [job(30, "done", "scrape", { applied: 0, failed: 0 }), job(29, "done", "scan", { audio: 16 })];
  assert.equal(mod.pickFocusJob(jobs)?.id, 30);
});

test("报告是坏 JSON 时不算有结果，回落到最新一条", () => {
  const broken = { id: 30, status: "done", kind: "scan", payload: "{not json" };
  const jobs = [broken, job(29, "done", "scan", { audio: 16 })];
  assert.equal(mod.pickFocusJob(jobs)?.id, 29, "坏 payload 不能把它当成有结果的任务");
});

test("全都没有结果时回落到最新一条，不返回 null", () => {
  const jobs = [job(30, "failed", "scan", undefined), job(29, "cancelled", "scan", undefined)];
  assert.equal(mod.pickFocusJob(jobs)?.id, 30);
});

test("最新一条失败且没有报告时仍然留在焦点上，不把失败藏起来", () => {
  // 刚失败的任务往往还没写 payload；若按「有报告」筛选会把它跳过去，
  // 首屏反而去讲上一条成功的刮削——失败就被藏进列表里了。
  const failed = { id: 30, status: "failed", kind: "scan", payload: null, error: "目标目录不可写" };
  const jobs = [failed, job(29, "done", "scrape", { applied: 5 })];
  assert.equal(mod.pickFocusJob(jobs)?.id, 30);
});

test("jobHasReport 只认本任务那套指标，不认别的字段", () => {
  assert.equal(mod.jobHasReport(job(1, "done", "scan", { audio: 16 })), true);
  assert.equal(mod.jobHasReport(job(1, "done", "scan", { applied: 5 })), false, "扫描任务的 applied 不是它的指标");
  assert.equal(mod.jobHasReport(job(1, "done", "scrape", { applied: 5 })), true);
  assert.equal(mod.jobHasReport(job(1, "done", "organize", { moved: 3 })), true);
  assert.equal(mod.jobHasReport(job(1, "done", "scan", undefined)), false);
});

test("回收区清理刚跑完时留在焦点上（purged 是它自己的指标，不是整理那套）", () => {
  // 后端 organize.rs 的清理报告是 {purged, errors}。以前展示口径沿用整理那套
  // （moved/skipped/failed），一个数都对不上，刚清完 3 首会被当成「没跑过」跳过；
  // 现在 trash-purge 有自己的一族（purge → purged/errors），口径与 payload 对齐。
  const purge = { id: 40, status: "done", kind: "trash-purge", payload: JSON.stringify({ purged: 3, errors: [] }), error: null };
  const jobs = [purge, job(39, "done", "scan", { audio: 10, added: 10 })];
  assert.equal(mod.jobHasReport(purge), true);
  assert.equal(mod.pickFocusJob(jobs)?.id, 40);
});
