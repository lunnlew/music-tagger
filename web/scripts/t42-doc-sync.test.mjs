import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  operationLines,
  COVERAGE_DENOMINATOR,
} from "../e2e/inventory/operation-lines.mjs";

// doc-sync:T42 —— issue #216 登记的两个 UI 缺口（复核页 J/K/A/R/S 键盘流、
// 移动端动作栏 `.mbar`）在分支完成后的**文档一致性守卫**。
//
// 这两个缺口原先在 tasks/todo.md 里被记成「未实现」，台账与源码一度相反；
// 本守卫照抄 u3-doc-sync.test.mjs 的「读文档 → 断言事实」模式，只是把事实换成
// 「已实现」这一侧：源码补上功能后，台账若回退成「未实现」，npm test 立刻变红。
// 同时锁死操作线清单条数 = 分母 = 30，保证只改 metadata、不动测试语义。

const doc = readFileSync(
  new URL("../../tasks/todo.md", import.meta.url),
  "utf8",
);
const lines = doc.split(/\r?\n/);

// T42 条目 + 其下紧随的缩进续行，遇到下一条 `- [ ] / [x] / [~]` 任务即止。
const t42Start = lines.findIndex((line) => /^- \[[ x~]\] T42\b/.test(line));
const t42 = t42Start === -1 ? "" : (() => {
  const block = [lines[t42Start]];
  for (let i = t42Start + 1; i < lines.length; i++) {
    if (/^- \[[ x~]\] /.test(lines[i])) break;
    block.push(lines[i]);
  }
  return block.join("\n");
})();

// T36 的 /review shipped 证据行（保留 1.2% 前缀，便于定位）。
const reviewLine = lines.find((line) => /\/review 1\.2%/.test(line)) ?? "";

test("T42 完成后标 [x]，并写明移动端动作栏已实现", () => {
  assert.ok(t42, "tasks/todo.md 须保留 T42 条目");
  assert.match(t42, /^- \[x\]/m, "两个缺口都已实现，T42 应标 [x]");
  assert.match(t42, /#216/, "T42 须指向 issue #216");
  assert.match(t42, /mobile-action-bar/, "T42 须点名动作栏的 testid（OL-30 按它断言）");
  assert.doesNotMatch(
    t42,
    /未实现|未落地/,
    "已实现后不得再写「未实现」（否则台账与源码相反）",
  );
});

test("T36 /review 行把键盘流与 mbar 记为已实现", () => {
  assert.ok(reviewLine, "tasks/todo.md 须保留 T36 /review 证据行");
  assert.match(reviewLine, /键盘流/, "键盘流已实现，应出现在 shipped 证据里");
  assert.match(reviewLine, /#216/, "T36 /review 行须指向 issue #216");
  assert.doesNotMatch(
    reviewLine,
    /均未实现/,
    "已实现后不得保留「均未实现」的旧口径",
  );
});

test("OL-30 note 指向硬断言（不再是 annotation-only）", () => {
  const ol30 = operationLines.find((ol) => ol.id === "OL-30");
  assert.ok(ol30, "operationLines 须保留 OL-30");
  assert.ok(ol30.note, "OL-30 须补 note（仅 metadata，不改 steps/branches/spec）");
  assert.match(ol30.note, /移动端动作栏/, "note 须点名移动端动作栏子项");
  assert.match(ol30.note, /#216/, "note 须指向 issue #216");
  assert.match(ol30.note, /硬断言/, "补上 testid 后该子项应是硬断言");
  assert.doesNotMatch(
    ol30.note,
    /annotation-only/,
    "不得继续把该子项写成 annotation-only",
  );
});

test("OL-13 note 指向键盘流用例", () => {
  const ol13 = operationLines.find((ol) => ol.id === "OL-13");
  assert.ok(ol13, "operationLines 须保留 OL-13");
  assert.match(ol13.note ?? "", /keyboard-flow/, "note 须指向 [OL-13:keyboard-flow] 用例");
});

test("inventory semantics unchanged: operationLines.length === COVERAGE_DENOMINATOR === 30", () => {
  assert.equal(operationLines.length, COVERAGE_DENOMINATOR);
  assert.equal(COVERAGE_DENOMINATOR, 30);
});
