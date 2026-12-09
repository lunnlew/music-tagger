import test from "node:test";
import assert from "node:assert/strict";

/**
 * #912：歧义行要能「看见候选、选一个、写进去」。
 *
 * 这条钉住计划层：`buildFixJobs` 决定「点执行修复到底写哪几条」。
 * repair 行照旧自动进；歧义行**只有用户显式选了候选**才进——页面默认不替用户选，
 * 这是 README「歧义不写」的界面侧落点。少这一层，「选中 = 真的写进去」就没有断言。
 */

const mod = await import("../src/lib/encodingFix.ts");

const repairRow = {
  track_id: 1,
  field: "title",
  current: "ÇçÌì",
  proposed: "晴天",
  status: "repair",
  candidates: [],
};

const ambiguousRow = {
  track_id: 2,
  field: "album",
  current: "ab",
  proposed: null,
  status: "ambiguous",
  candidates: [
    { encoding: "GB18030", text: "专辑甲" },
    { encoding: "BIG5", text: "專輯乙" },
  ],
};

test("接口的 `编码: 文本` 拆成结构化候选（只切第一处冒号）", () => {
  assert.deepEqual(mod.parseCandidates(["GB18030: 晴天", "BIG5: 晴天"]), [
    { encoding: "GB18030", text: "晴天" },
    { encoding: "BIG5", text: "晴天" },
  ]);
  assert.deepEqual(mod.parseCandidates(["GB18030: 晴天: 现场版"]), [
    { encoding: "GB18030", text: "晴天: 现场版" },
  ]);
});

test("候选缺字段/形状不认识时丢掉，不编造", () => {
  assert.deepEqual(mod.parseCandidates(undefined), []);
  assert.deepEqual(mod.parseCandidates(null), []);
  assert.deepEqual(mod.parseCandidates("GB18030: x"), [], "顶层不是数组就不猜");
  assert.deepEqual(mod.parseCandidates([42, null, "", "BIG5: 專輯"]), [
    { encoding: "BIG5", text: "專輯" },
  ]);
});

test("已经结构化的候选原样接受（后端将来改成对象时前端不用再改）", () => {
  assert.deepEqual(mod.parseCandidates([{ encoding: "cp1252", text: "Café" }]), [
    { encoding: "cp1252", text: "Café" },
  ]);
});

test("repair 行恒进计划，歧义行未选时一条都不写", () => {
  const jobs = mod.buildFixJobs([repairRow, ambiguousRow]);
  assert.deepEqual(jobs, [
    { track_id: 1, field: "title", from: "ÇçÌì", to: "晴天" },
  ]);
});

test("选中候选后，歧义行按该候选解出的文本写入", () => {
  const jobs = mod.buildFixJobs([repairRow, ambiguousRow], { "2:album": "BIG5" });
  assert.deepEqual(jobs, [
    { track_id: 1, field: "title", from: "ÇçÌì", to: "晴天" },
    { track_id: 2, field: "album", from: "ab", to: "專輯乙" },
  ]);
});

test("选中的编码不在候选里 / 候选文本为空时仍然不写", () => {
  assert.deepEqual(mod.buildFixJobs([ambiguousRow], { "2:album": "Shift-JIS" }), []);
  const emptyText = { ...ambiguousRow, candidates: [{ encoding: "BIG5", text: "" }] };
  assert.deepEqual(mod.buildFixJobs([emptyText], { "2:album": "BIG5" }), []);
});

test("选择状态按「曲目:字段」区分，不会串行", () => {
  const other = { ...ambiguousRow, field: "title" };
  const jobs = mod.buildFixJobs([ambiguousRow, other], { "2:album": "GB18030" });
  assert.deepEqual(jobs, [
    { track_id: 2, field: "album", from: "ab", to: "专辑甲" },
  ]);
});
