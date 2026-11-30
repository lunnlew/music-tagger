import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

// doc-sync:U3 —— U3（候选打分构成 / 多候选分字段打分）已随 a8cecf5（PR #110）落地：
// ScoreBreakdown DTO（`crates/mt-api/src/lib.rs`）、路由（`crates/mt-server/src/routes/misc.rs`）、
// 表格（`web/src/features/match/ScoreBreakdownTable.tsx`）、样式（`web/src/styles/page-match.css`）。
// 但 tasks/todo.md 仍把 U3 留作 [ ]，并写着「后端目前只返回单候选分数」这一已不存在的缺口。
// 本守卫（照抄 node-version-doc.test.mjs 的「读文档 → 断言事实」模式）确保任务清单与已发布证据同步；
// 文档一旦回退到旧口径，npm test 立刻变红。

const doc = readFileSync(
  new URL("../../tasks/todo.md", import.meta.url),
  "utf8",
);

// U3 条目 + 其下紧随的缩进续行（完成说明），遇到下一条 `- [ ] / - [x]` 任务即止。
const lines = doc.split(/\r?\n/);
const start = lines.findIndex((line) => /\*\*U3\*\*/.test(line));
const u3 = start === -1 ? "" : (() => {
  const block = [lines[start]];
  for (let i = start + 1; i < lines.length; i++) {
    if (/^- \[[ x]\] \*\*/.test(lines[i])) break;
    block.push(lines[i]);
  }
  return block.join("\n");
})();

test("U3 is checked off now that score breakdown has shipped", () => {
  assert.ok(u3, "tasks/todo.md 须保留 U3 条目");
  assert.match(
    u3,
    /- \[x\] \*\*U3\*\*/,
    "U3 已随 a8cecf5 / PR #110 落地，须标 [x]（不再是未完成缺口）",
  );
});

test("U3 no longer claims the backend returns only a single candidate score", () => {
  assert.ok(u3, "tasks/todo.md 须保留 U3 条目");
  assert.doesNotMatch(
    u3,
    /后端目前只返回单候选分数/,
    "「后端只返回单候选分数」的旧缺口描述必须移除",
  );
  assert.match(
    u3,
    /单候选分数[^\n]*关闭/,
    "须明确写出「单候选分数」缺口已关闭，而不只是删掉旧描述",
  );
});

test("U3 completion note records the shipped ScoreBreakdown evidence", () => {
  assert.ok(u3, "tasks/todo.md 须保留 U3 条目");
  assert.match(u3, /a8cecf5/, "须点名落地提交 a8cecf5（PR #110）");
  assert.match(u3, /ScoreBreakdown/, "须点名 ScoreBreakdown DTO / 表格证据");
  for (const file of [
    "crates/mt-api/src/lib.rs",
    "crates/mt-server/src/routes/misc.rs",
    "web/src/features/match/ScoreBreakdownTable.tsx",
    "web/src/styles/page-match.css",
  ]) {
    assert.ok(u3.includes(file), `完成说明须点到已 shipped 的文件 ${file}`);
  }
});
