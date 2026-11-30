import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  operationLines,
  COVERAGE_DENOMINATOR,
} from "../e2e/inventory/operation-lines.mjs";

// doc-sync:T42 —— issue #216 登记的两个 UI 缺口（复核页 J/K/A/R/S 键盘流、
// 移动端动作栏 `.mbar`）已被 repo 内证据确认未实现：
//   web/e2e/inventory/operation-lines.mjs:97（OL-13 note）
//   docs/06-automation.md:128
//   tasks/plan-test-unification.md:178 / :181
// 但 tasks/todo.md 仍把 T36 /review 行里这两项算作 shipped、把 T42 整体标 [x]；
// OL-30 也没有 note 标注「移动端动作栏」只做注解。本守卫照抄 u3-doc-sync.test.mjs
// 的「读文档 → 断言事实」模式：台账一旦回退到旧口径，npm test 立刻变红；
// 同时锁死操作线清单条数 = 分母 = 30，保证这次只改 metadata、不动测试语义。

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

test("T42 is not marked plain [x] and records the #216 gap", () => {
  assert.ok(t42, "tasks/todo.md 须保留 T42 条目");
  assert.doesNotMatch(
    t42,
    /^- \[x\]/m,
    "T42 含未落地子项，不能整体标 [x]（本文件用 [~] 表示部分完成）",
  );
  assert.match(t42, /#216/, "T42 须指向 issue #216");
  assert.match(
    t42,
    /未实现|未落地/,
    "T42 须明确写出移动端动作栏未实现/未落地",
  );
});

test("T36 /review line drops the unimplemented J/K/A/R/S and mbar from shipped evidence", () => {
  assert.ok(reviewLine, "tasks/todo.md 须保留 T36 /review 证据行");
  assert.doesNotMatch(
    reviewLine,
    /J\/K\/A\/R\/S 键盘流/,
    "键盘流未实现（见 OL-13 note / docs/06-automation.md:128），不得列作 shipped",
  );
  assert.doesNotMatch(
    reviewLine,
    /mbar/,
    "移动端动作栏未实现（见 plan-test-unification.md:178），不得列作 shipped",
  );
  assert.match(
    reviewLine,
    /#216/,
    "T36 /review 行须指向 issue #216，说明两项缺口仍未实现",
  );
});

test("OL-30 note marks the mobile action bar annotation-only per #216", () => {
  const ol30 = operationLines.find((ol) => ol.id === "OL-30");
  assert.ok(ol30, "operationLines 须保留 OL-30");
  assert.ok(ol30.note, "OL-30 须补 note（仅 metadata，不改 steps/branches/spec）");
  assert.match(ol30.note, /移动端动作栏/, "note 须点名未实现的移动端动作栏子项");
  assert.match(ol30.note, /#216/, "note 须指向 issue #216");
});

test("inventory semantics unchanged: operationLines.length === COVERAGE_DENOMINATOR === 30", () => {
  assert.equal(operationLines.length, COVERAGE_DENOMINATOR);
  assert.equal(COVERAGE_DENOMINATOR, 30);
});
