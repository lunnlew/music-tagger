import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #961：匹配页候选条的可见窗口。
 *
 * 旧实现 `cands.slice(0, 4)` 把第 5 个以后的候选完全丢掉（侧栏却写着
 * 「候选 release N」），窄屏还整块 `display:none`。这条钉住「默认露几个 /
 * 还剩几个可展开」的判据，页面据此渲染 pill 与「加载更多 +N」。
 *
 * 与 `export-field-scope.test.mjs` 同一套做法：`.ts` 用仓库已声明的
 * typescript 编成 CJS 再 require。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "candidate-picks-test");

function compile() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const program = ts.createProgram([path.join(SRC, "features", "match", "candidatePicks.ts")], {
    outDir: OUT,
    rootDir: SRC,
    module: ts.ModuleKind.CommonJS,
    target: ts.ScriptTarget.ES2022,
    esModuleInterop: true,
    skipLibCheck: true,
    noEmitOnError: false,
    strict: true,
    isolatedModules: true,
  });
  const emitted = program.emit();
  const diagnostics = [
    ...program.getSyntacticDiagnostics(),
    ...program.getSemanticDiagnostics(),
    ...emitted.diagnostics,
  ];
  if (diagnostics.length) {
    throw new Error(
      "编译失败：\n" +
        ts.formatDiagnosticsWithColorAndContext(diagnostics, {
          getCanonicalFileName: (f) => f,
          getCurrentDirectory: () => SRC,
          getNewLine: () => "\n",
        }),
    );
  }
  fs.writeFileSync(path.join(OUT, "package.json"), JSON.stringify({ type: "commonjs" }), "utf8");
  const req = createRequire(import.meta.url);
  return req(path.join(OUT, "features", "match", "candidatePicks.js"));
}

const picks = compile();

after(() => {
  fs.rmSync(OUT, { recursive: true, force: true });
});

test("候选不足 4 个：全显示，没有「加载更多」", () => {
  for (const total of [0, 1, 3, 4]) {
    assert.deepEqual(
      picks.visibleCandidateIndexes(total, false),
      Array.from({ length: total }, (_, i) => i),
      `total=${total} 时应显示全部`,
    );
    assert.equal(picks.hiddenCandidateCount(total, false), 0, `total=${total} 时没有隐藏项`);
  }
});

test("候选多于 4 个：默认只露前 4 个，剩下的计数可见可展开", () => {
  assert.deepEqual(picks.visibleCandidateIndexes(12, false), [0, 1, 2, 3]);
  assert.equal(picks.hiddenCandidateCount(12, false), 8, "「加载更多 +8」");
  // 展开后全部可点——这正是旧实现丢掉的那 8 个
  assert.deepEqual(
    picks.visibleCandidateIndexes(12, true),
    Array.from({ length: 12 }, (_, i) => i),
  );
  assert.equal(picks.hiddenCandidateCount(12, true), 0);
});

test("展开只影响可见窗口，不改变下标语义（选中仍是候选下标）", () => {
  const collapsed = picks.visibleCandidateIndexes(7, false);
  const expanded = picks.visibleCandidateIndexes(7, true);
  assert.deepEqual(expanded.slice(0, collapsed.length), collapsed);
  assert.equal(expanded.at(-1), 6, "最后一个候选的下标必须是 6，页面用它回填 picked");
});

test("非法总数按 0 处理，小数向下取整，不抛异常、不返回负长度", () => {
  for (const total of [-3, Number.NaN, Number.POSITIVE_INFINITY]) {
    assert.deepEqual(picks.visibleCandidateIndexes(total, false), [], `total=${total}`);
    assert.equal(picks.hiddenCandidateCount(total, false), 0);
  }
  assert.deepEqual(picks.visibleCandidateIndexes(2.7, false), [0, 1], "小数按整数个候选处理");
});

test("默认可见数就是 4（页面外观与旧实现一致）", () => {
  assert.equal(picks.CAND_PILLS_VISIBLE, 4);
});

/**
 * #967：当前选中下标。左栏列表 / 右上 pill / 打分构成表三处共用它，
 * 所以边界只在这里判一次：谁都不许自己再写一套「默认选第一个」。
 */
test("选中下标：后端判「分数接近」且用户没选过 ⇒ -1（不把第一个候选当默认答案）", () => {
  assert.equal(
    picks.activeCandidateIndex({ picked: 0, chosen: false, ambiguous: true, count: 3 }),
    -1,
  );
  // 用户点过任意一行（包括第一行）之后才允许有选中态
  assert.equal(
    picks.activeCandidateIndex({ picked: 0, chosen: true, ambiguous: true, count: 3 }),
    0,
  );
  // 后端说分数不接近时，默认第一行就是答案（与旧行为一致）
  assert.equal(
    picks.activeCandidateIndex({ picked: 0, chosen: false, ambiguous: false, count: 3 }),
    0,
  );
});

test("选中下标：0 个候选 ⇒ -1，越界夹到有效范围，负数夹到 0", () => {
  assert.equal(picks.activeCandidateIndex({ picked: 0, chosen: true, ambiguous: false, count: 0 }), -1);
  assert.equal(
    picks.activeCandidateIndex({ picked: 5, chosen: true, ambiguous: false, count: 3 }),
    2,
    "候选刷新后变少：夹到最后一个，而不是让选中态消失",
  );
  assert.equal(picks.activeCandidateIndex({ picked: -2, chosen: true, ambiguous: false, count: 3 }), 0);
  assert.equal(
    picks.activeCandidateIndex({ picked: Number.NaN, chosen: true, ambiguous: false, count: 2 }),
    0,
    "NaN 按 0 处理，不把 NaN 传进下标",
  );
});

