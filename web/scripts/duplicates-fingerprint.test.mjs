import test from "node:test";
import assert from "node:assert/strict";

import { buildBuckets } from "../src/features/library/duplicates.ts";

/**
 * #665（#658 R5 / 父单 #571 第 5 条）：重复组要把指纹数值摆到界面上。
 *
 * 症状（2026-12-07 稽核，`origin/main`）：后端 `/api/duplicates` 的 exact/acoustic
 * 组带着 `fp`，DTO 也声明了字段，但前端 **零渲染** —— `git grep '\.fp\b' -- web/src`
 * 0 命中，i18n 里留着 `{fp}` 占位符没有任何组件喂它。
 *
 * 这里钉的是**用户能看见的两件事**：组上带着可展示的指纹串（长的截断）、
 * 以及完整值还留着可核对（`title`）。断言走 `buildBuckets`（base 上就有的导出），
 * 所以父提交上跑是**断言红**而不是「模块缺失」。
 */

const g = (over = {}) => ({
  key: "exact:1,2",
  count: 2,
  total_bytes: 3 * 1024 * 1024,
  paths: ["lossless/晴天.flac", "mp3/晴天.mp3"],
  track_ids: [1, 2],
  members: [],
  title: "晴天",
  artist: "周杰伦",
  ...over,
});

test("#665 确定重复组带上内容指纹原值（18 字符，不截断）", () => {
  const [exact] = buildBuckets({ exact: [g({ fp: "c:0123456789abcdef" })], acoustic: [], groups: [] });
  assert.equal(exact.groups[0].fpDisplay, "c:0123456789abcdef");
  assert.equal(exact.groups[0].fpFull, "c:0123456789abcdef", "完整值要留一份给 title 核对");
});

test("#665 同一录音组的 Chromaprint 指纹截断到 16 字符，完整值不丢", () => {
  const long = "cp:0123456789abcdef0123456789abcdef0123456789";
  const [exact, acoustic] = buildBuckets({
    exact: [],
    acoustic: [g({ key: "acoustic:1,2", fp: long })],
    groups: [],
  });
  assert.deepEqual(exact.groups, [], "空档仍是空数组");
  assert.equal(
    acoustic.groups[0].fpDisplay,
    "cp:0123456789abcdef…",
    "只保留前缀 + 16 个字符，界面才不会被几百字符冲散",
  );
  assert.equal(acoustic.groups[0].fpFull, long, "截断只影响展示串，完整指纹必须原样保留");
});

test("#665 没有指纹的组（疑似重复）不给假的指纹串", () => {
  const buckets = buildBuckets({ exact: [], acoustic: [], groups: [g({ key: "meta:3,4", fp: undefined })] });
  const meta = buckets.find((b) => b.kind === "meta");
  assert.equal(meta.groups[0].fpDisplay, "", "空指纹 → 空串，组件据此不渲染那一行");
  assert.equal(meta.groups[0].fpFull, "");
});
