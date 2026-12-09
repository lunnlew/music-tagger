import test from "node:test";
import assert from "node:assert/strict";
import { timelineChangeSummary } from "../src/features/history/timelineChanged.ts";

/** 中文是源语言：identity t 直接返回 i18n key（带变量代入），便于断言映射到的中文键。 */
const identity = (key, vars) => {
  if (vars === undefined) return key;
  return Object.entries(vars).reduce((acc, [k, v]) => acc.split(`{${k}}`).join(String(v)), key);
};

test("首版显示「首次写入」，与「无字段变化」区分开", () => {
  const s = timelineChangeSummary([], true, identity);
  assert.equal(s.kind, "baseline");
  assert.equal(s.text, "首次写入");
  assert.equal(s.text, "首次写入", "首版不能冒充「两版一样」");
});

test("两版一致显示「无字段变化」", () => {
  const s = timelineChangeSummary([], false, identity);
  assert.equal(s.kind, "none");
  assert.equal(s.text, "无字段变化");
});

test("改动 N 个字段按顺序列出中文名", () => {
  const s = timelineChangeSummary(["title", "artist", "year"], false, identity);
  assert.equal(s.kind, "changed");
  assert.equal(s.text, "改动 3 个字段 · 标题、艺术家、年份");
});

test("未知字段 key 原样显示，不冒充已知字段名", () => {
  const s = timelineChangeSummary(["bpm", "some_future_field"], false, identity);
  assert.equal(s.text, "改动 2 个字段 · BPM、some_future_field");
});

test("老后端不返回 changed/baseline 时按「无变化」兜底，不整页报错", () => {
  const s = timelineChangeSummary(undefined, undefined, identity);
  assert.equal(s.kind, "none");
  assert.equal(s.text, "无字段变化");
});
