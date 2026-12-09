import test from "node:test";
import assert from "node:assert/strict";

/**
 * #935：编码体检页「仅重试失败项」。
 *
 * 上一轮 #931 把逐条回执挂到了行上，但失败的行只是个徽标 —— 想再试一次只能点
 * 「执行修复」把整份计划重发一遍（已经写进去的条目会再写一次）。这里钉住三件事：
 * - `retryJobs` 只挑出上一轮**失败**的条目，顺序不变、没提交过的条目不算；
 * - 重试只提交这几条（`runFixAll` 收到的条数 = 失败条数）；
 * - `mergeReceipt` 把重试结果并进旧回执，原本成功的行不因这次没提交而被抹掉。
 */

const mod = await import("../src/lib/encodingFix.ts");

const job = (track_id, field = "title") => ({ track_id, field, from: `from${track_id}`, to: `to${track_id}` });

test("retryJobs 只返回上一轮失败的条目，顺序与计划一致", () => {
  const jobs = [job(3), job(1, "album"), job(2), job(1, "title")];
  const receipt = { "3:title": "ok", "1:album": "fail", "2:title": "fail", "1:title": "ok" };
  assert.deepEqual(mod.retryJobs(jobs, receipt), [job(1, "album"), job(2)]);
});

test("回执里没有的条目（上一轮没提交过）不算失败，不进重试", () => {
  const jobs = [job(1), job(2)];
  assert.deepEqual(mod.retryJobs(jobs, { "2:title": "ok" }), []);
  assert.deepEqual(mod.retryJobs(jobs, {}), []);
});

test("同一首曲目的不同字段各判各的：title 成功不影响 album 重试", () => {
  const jobs = [job(9, "title"), job(9, "album")];
  const receipt = { "9:title": "ok", "9:album": "fail" };
  assert.deepEqual(mod.retryJobs(jobs, receipt), [job(9, "album")]);
});

test("重试只提交失败的那几条：成功过的条目不进第二次请求", async () => {
  const jobs = [job(1), job(2), job(3), job(4)];
  // 第一轮：2 号与 4 号失败。
  const first = [];
  await mod.runFixAll(
    jobs,
    async (j) => {
      if (j.track_id % 2 === 0) throw new Error("只读模式");
    },
    (r) => first.push(r),
  );
  const receipt = mod.receiptByRow(first);
  const retry = mod.retryJobs(jobs, receipt);
  assert.deepEqual(retry, [job(2), job(4)], "只有失败的两条该被重试");

  const sent = [];
  const second = await mod.runFixAll(retry, async (j) => {
    sent.push(`${j.track_id}:${j.field}`);
  });
  assert.deepEqual(sent, ["2:title", "4:title"], "重试请求里不能出现已经成功的 1 / 3");
  assert.deepEqual(second, { total: 2, ok: 2, fail: 0 });
});

test("mergeReceipt：成功过的行保留、重试成功的行变 ok、重试又失败的仍是 fail", () => {
  const prev = { "1:title": "ok", "2:title": "fail", "3:title": "ok", "4:title": "fail" };
  const results = [
    { job: job(2), ok: true },
    { job: job(4), ok: false },
  ];
  assert.deepEqual(mod.mergeReceipt(prev, results), {
    "1:title": "ok",
    "2:title": "ok",
    "3:title": "ok",
    "4:title": "fail",
  });
});

test("一轮失败 → 重试 → 全部成功的完整口径：回执里没有 fail", async () => {
  const jobs = [job(1), job(2), job(3)];
  const first = [];
  await mod.runFixAll(
    jobs,
    async (j) => {
      if (j.track_id !== 2) throw new Error("文件不可写");
    },
    (r) => first.push(r),
  );
  let receipt = mod.receiptByRow(first);
  assert.deepEqual(receipt, { "1:title": "fail", "2:title": "ok", "3:title": "fail" });

  const second = [];
  await mod.runFixAll(
    mod.retryJobs(jobs, receipt),
    async () => {},
    (r) => second.push(r),
  );
  receipt = mod.mergeReceipt(receipt, second);
  assert.equal(Object.values(receipt).filter((v) => v === "ok").length, 3);
  assert.equal(Object.values(receipt).filter((v) => v === "fail").length, 0);
  assert.deepEqual(mod.retryJobs(jobs, receipt), [], "全部成功后按钮应当消失");
});
