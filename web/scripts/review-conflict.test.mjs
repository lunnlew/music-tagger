import test from "node:test";
import assert from "node:assert/strict";
import * as acceptTargets from "../src/features/review/acceptTargets.ts";

// 命名空间导入再解构：父提交上模块仍然存在（只是没有这两个导出），
// 失败发生在调用时（TypeError），而不是链接期的「模块缺失」。
const { conflictFields, conflictingAlternatives } = acceptTargets;

/**
 * #99 窄切片：复核页要能看出「多源冲突」，并把落选来源的值摆出来。
 *
 * 后端 `merge_by_field` / `collect_multi_source_evidence` 把落选值放在
 * `proposals[].alternatives` 里；同值的 alternatives 是「两个源同意」的证据，不是冲突。
 * 这里断言的是**判定行为**（哪些字段算冲突、给用户看哪些备选），
 * 不读源码文本、不查 AST（testing.md §1）。
 */

const field = (over = {}) => ({
  field: "title",
  from: "旧标题",
  to: "新标题",
  source: "musicbrainz",
  ...over,
});

/** 一条待复核建议：只需 proposals 参与判定 */
const item = (proposals) => ({
  track_id: 1,
  score: 0.9,
  current: { title: "", artist: "", album: "" },
  proposals,
});

test("同一字段另一个来源给出不同值 → 判为多源冲突", () => {
  const p = item([
    field({
      alternatives: [{ source: "discogs", to: "另一个标题" }],
    }),
  ]);
  assert.deepEqual(conflictFields(p), ["title"]);
});

test("同字段同值（大小写 / 空白差异）不算冲突", () => {
  const p = item([
    field({
      to: "Abbey Road",
      alternatives: [{ source: "discogs", to: "  abbey road " }],
    }),
  ]);
  assert.deepEqual(conflictFields(p), [], "两个源说同一件事，标成冲突会制造噪音");
  assert.deepEqual(conflictingAlternatives(p, "title"), [], "同值备选没有信息量，不显示");
});

test("没有 alternatives 的旧 payload 不误报冲突", () => {
  const p = item([field()]);
  assert.deepEqual(conflictFields(p), []);
  assert.deepEqual(conflictingAlternatives(p, "title"), []);
});

test("同一字段在 proposals 里出现两次且来源不同（历史形态）仍判冲突", () => {
  const p = item([
    field({ source: "musicbrainz", to: "A" }),
    field({ source: "discogs", to: "B" }),
  ]);
  assert.deepEqual(conflictFields(p), ["title"]);
});

test("只标有分歧的字段，同值的其它字段不受牵连", () => {
  const p = item([
    field({ field: "title", to: "晴天", alternatives: [{ source: "qq", to: "晴天 (Live)" }] }),
    field({ field: "artist", to: "周杰伦", from: "周杰倫", alternatives: [{ source: "qq", to: "周杰伦" }] }),
    field({ field: "year", to: "2003", alternatives: [] }),
  ]);
  assert.deepEqual(conflictFields(p), ["title"]);
});

test("备选值带来源与值；空值 / 缺 source 的备选不丢信息也不制造假值", () => {
  const p = item([
    field({
      alternatives: [
        { source: "discogs", to: "另一个标题" },
        { to: null },
        { source: "qq", to: "   " },
        { source: "nfo", to: "本地标题" },
      ],
    }),
  ]);
  assert.deepEqual(conflictingAlternatives(p, "title"), [
    { source: "discogs", value: "另一个标题" },
    { source: "nfo", value: "本地标题" },
  ]);
});

test("别的字段没有该字段时返回空列表", () => {
  const p = item([field({ field: "album" })]);
  assert.deepEqual(conflictingAlternatives(p, "title"), []);
  assert.deepEqual(conflictFields(p), []);
});
