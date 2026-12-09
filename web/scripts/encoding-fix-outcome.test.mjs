import test from "node:test";
import assert from "node:assert/strict";

/**
 * #916：编码体检页「执行修复」只写前 100 条却报「修复完成」。
 *
 * 这条钉住两层：
 * - `runFixAll`：清单上有多少条就提交多少条（页面那块 `slice(0, 100)` 的回归点）；
 * - `fixOutcome`：提示里的「成功 X / 共 N / 失败 Y」与真实结果一致，不再一律说「修复完成」。
 *
 * 两条都只断行为（提交了哪些 job、返回的计数与文案），不读源码文本。
 */

const mod = await import("../src/lib/encodingFix.ts");

const job = (i) => ({ track_id: i, field: "title", from: `from${i}`, to: `to${i}` });

test("清单上有多少条就提交多少条：520 条一条不少，顺序不变", async () => {
  const jobs = Array.from({ length: 520 }, (_, i) => job(i + 1));
  const seen = [];
  const run = await mod.runFixAll(jobs, async (j) => {
    seen.push(j.track_id);
  });
  assert.equal(seen.length, 520, "超过 100 条也必须全部提交");
  assert.deepEqual(seen.slice(0, 3), [1, 2, 3]);
  assert.equal(seen[519], 520, "最后一条也要提交（不是前 100 条）");
  assert.deepEqual(run, { total: 520, ok: 520, fail: 0 });
});

test("空计划不发任何请求", async () => {
  let calls = 0;
  const run = await mod.runFixAll([], async () => {
    calls += 1;
  });
  assert.equal(calls, 0);
  assert.deepEqual(run, { total: 0, ok: 0, fail: 0 });
});

test("单条失败不影响后面的条目，成功与失败分开计数", async () => {
  const jobs = [job(1), job(2), job(3), job(4)];
  const seen = [];
  const run = await mod.runFixAll(jobs, async (j) => {
    seen.push(j.track_id);
    if (j.track_id === 2) throw new Error("只读模式");
    if (j.track_id === 4) throw new Error("文件不可写");
  });
  assert.deepEqual(seen, [1, 2, 3, 4], "失败之后还要继续，顺序不变");
  assert.deepEqual(run, { total: 4, ok: 2, fail: 2 });
});

test("没有可修条目：文案是「没有可自动修复的条目」，不报修复完成", () => {
  const out = mod.fixOutcome({ total: 0, ok: 0, fail: 0 });
  assert.equal(out.tone, "empty");
  assert.match(out.text, /没有可自动修复的条目/);
  assert.doesNotMatch(out.text, /修复完成/);
});

test("全部成功：文案同时出现「成功 N」与「共 M」", () => {
  const out = mod.fixOutcome({ total: 5, ok: 5, fail: 0 });
  assert.equal(out.tone, "success");
  assert.match(out.text, /成功 5 条/);
  assert.match(out.text, /共 5 条/);
  assert.doesNotMatch(out.text, /失败/);
});

test("部分失败：三个数字都在，且文案与全成功可区分", () => {
  const out = mod.fixOutcome({ total: 5, ok: 3, fail: 2 });
  assert.equal(out.tone, "partial");
  assert.match(out.text, /成功 3 条/);
  assert.match(out.text, /共 5 条/);
  assert.match(out.text, /失败 2 条/);
  assert.notEqual(out.text, mod.fixOutcome({ total: 5, ok: 5, fail: 0 }).text);
});

test("全军覆没：不说「修复完成」", () => {
  const out = mod.fixOutcome({ total: 5, ok: 0, fail: 5 });
  assert.equal(out.tone, "failed");
  assert.match(out.text, /失败 5 条/);
  assert.match(out.text, /共 5 条/);
  assert.doesNotMatch(out.text, /修复完成/);
});

test("总数原样报出：520 条不会被写成 100 条", () => {
  const out = mod.fixOutcome({ total: 520, ok: 520, fail: 0 });
  assert.match(out.text, /共 520 条/);
  assert.doesNotMatch(out.text, /共 100 条/);
});

test("runFixAll 的计数直接喂给 fixOutcome：界面上的数字与现实一致", async () => {
  const jobs = Array.from({ length: 320 }, (_, i) => job(i + 1));
  const run = await mod.runFixAll(jobs, async (j) => {
    if (j.track_id > 318) throw new Error("文件不可写");
  });
  const out = mod.fixOutcome(run);
  assert.equal(run.total, 320);
  assert.equal(out.tone, "partial");
  assert.match(out.text, /成功 318 条/);
  assert.match(out.text, /共 320 条/);
  assert.match(out.text, /失败 2 条/);
});
