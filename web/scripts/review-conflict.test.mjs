import test from "node:test";
import assert from "node:assert/strict";
import * as acceptTargets from "../src/features/review/acceptTargets.ts";

// 命名空间导入再解构：父提交上模块仍然存在（只是没有这两个导出），
// 失败发生在调用时（TypeError），而不是链接期的「模块缺失」。
const { conflictFields, conflictingAlternatives } = acceptTargets;

/**
 * #99 窄切片：复核页要能看出「多源冲突」，并把落选来源的值摆出来。
 *
 * 判定输入是后端算好的 `conflict_alternatives`——它已经用项目唯一归一化
 * （`mt_core::score::normalize`：简繁 / 全角 / 标点 / 空白 / 大小写）过滤过，
 * 前端不再自己比字符串。这里断言的是页面的**读取与展示口径**：
 * 只有真正有分歧、且用户点开能看到的字段才标冲突。
 */

const field = (over = {}) => ({
  field: "title",
  from: "旧标题",
  to: "新标题",
  source: "musicbrainz",
  conflict_alternatives: [],
  ...over,
});

/** 一条待复核建议：只需 proposals 参与判定 */
const item = (proposals) => ({
  track_id: 1,
  score: 0.9,
  current: { title: "", artist: "", album: "" },
  proposals,
});

test("后端标出不同值的备选 → 判为多源冲突并给出备选", () => {
  const p = item([
    field({ conflict_alternatives: [{ source: "discogs", value: "另一个标题" }] }),
  ]);
  assert.deepEqual(conflictFields(p), ["title"]);
  assert.deepEqual(conflictingAlternatives(p, "title"), [
    { source: "discogs", value: "另一个标题" },
  ]);
});

test("后端归一化后同值（空备选）不算冲突", () => {
  const p = item([field({ conflict_alternatives: [] })]);
  assert.deepEqual(conflictFields(p), []);
  assert.deepEqual(conflictingAlternatives(p, "title"), []);
});

test("旧后端没有 conflict_alternatives 键时不误报冲突", () => {
  const { conflict_alternatives: _omit, ...legacy } = field();
  const p = item([legacy]);
  assert.deepEqual(conflictFields(p), []);
  assert.deepEqual(conflictingAlternatives(p, "title"), []);
});

test("只有 script_only 提案的字段不标冲突（抽屉不会渲染这一行，备选也就无从显示）", () => {
  const p = item([
    field({
      script_only: true,
      conflict_alternatives: [{ source: "qq", value: "为了你 (Live)" }],
    }),
  ]);
  assert.deepEqual(conflictFields(p), [], "标了冲突却看不到备选，比不标更糟");
});

test("同字段还有实质改动提案时，script_only 行里的备选也能看到", () => {
  const p = item([
    field({
      script_only: true,
      conflict_alternatives: [{ source: "qq", value: "为了你 (Live)" }],
    }),
    field({ script_only: false, from: "旧", to: "新", conflict_alternatives: [] }),
  ]);
  assert.deepEqual(conflictFields(p), ["title"]);
  assert.deepEqual(conflictingAlternatives(p, "title"), [
    { source: "qq", value: "为了你 (Live)" },
  ]);
});

test("同字段多条提案的备选合并去重", () => {
  const p = item([
    field({ conflict_alternatives: [{ source: "discogs", value: "A" }] }),
    field({
      conflict_alternatives: [
        { source: "discogs", value: "A" },
        { source: "nfo", value: "本地标题" },
      ],
    }),
  ]);
  assert.deepEqual(conflictingAlternatives(p, "title"), [
    { source: "discogs", value: "A" },
    { source: "nfo", value: "本地标题" },
  ]);
});

test("只标有分歧的字段，其它字段不受牵连", () => {
  const p = item([
    field({
      field: "title",
      conflict_alternatives: [{ source: "qq", value: "晚风 (Live)" }],
    }),
    field({ field: "artist", to: "顾云舟" }),
    field({ field: "year", to: "2003" }),
  ]);
  assert.deepEqual(conflictFields(p), ["title"]);
});

test("备选里空值不显示；缺 source 时给出占位而不是空字符串", () => {
  const p = item([
    field({
      conflict_alternatives: [
        { source: "", value: "   " },
        { source: "", value: "实在的值" },
      ],
    }),
  ]);
  assert.deepEqual(conflictingAlternatives(p, "title"), [
    { source: "?", value: "实在的值" },
  ]);
});

test("别的字段没有该字段时返回空列表", () => {
  const p = item([field({ field: "album" })]);
  assert.deepEqual(conflictingAlternatives(p, "title"), []);
  assert.deepEqual(conflictFields(p), []);
});
