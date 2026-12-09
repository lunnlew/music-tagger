import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #944：导入向导第 4 步「预览写入」只渲染 `plan.rows` 的前 200 行，第 201 行
 * 往后在界面上没有出口 —— 上千行的 CSV 里用户只能「看不见就执行导入」。
 *
 * 这条钉住分页里**能离线断言的那半**（纯判定）：
 *   ① 剩余行数：`loaded === total` 时不给按钮；
 *   ② 下一次可见行数：加一页、封顶在总行数，翻到底不会越界；
 *   ③ 渲染的切片与底部「已显示 N / 共 M 条」用同一个口径（不出现表比文字多一行）。
 *
 * 组件那半（`ImportPage` 真的把限制抬起来）由 E2E/人工覆盖：这里与
 * `history-timeline-paging.test.mjs` 同一套做法，`.ts` 编译成 CJS 再 require。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "import-plan-paging-test");

function compile() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const program = ts.createProgram([path.join(SRC, "features", "import1", "planPaging.ts")], {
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
  // web/package.json 是 "type": "module"，编译产物要按 CJS 解释 → 临时目录自带 package.json
  fs.writeFileSync(path.join(OUT, "package.json"), JSON.stringify({ type: "commonjs" }), "utf8");
  const req = createRequire(import.meta.url);
  return req(path.join(OUT, "features", "import1", "planPaging.js"));
}

const paging = compile();

test("第一页就是老的 200 行口径", () => {
  assert.equal(paging.PLAN_PAGE_SIZE, 200);
  assert.equal(paging.planVisibleLimit(200, 5000), 200);
});

test("剩余行数：翻完（limit 已到总数）时不给按钮", () => {
  assert.equal(paging.planMoreRemaining(200, 5000), 4800);
  assert.equal(paging.planMoreRemaining(400, 5000), 4600);
  assert.equal(paging.planMoreRemaining(5000, 5000), 0);
  // limit 超过总行数也不该出现负数
  assert.equal(paging.planMoreRemaining(9999, 5000), 0);
});

test("加载更多一次加一页，且封顶在总行数", () => {
  assert.equal(paging.planNextLimit(200, 5000), 400);
  assert.equal(paging.planNextLimit(4800, 5000), 5000);
  assert.equal(paging.planNextLimit(5000, 5000), 5000);
  // 最后一页不足 200 行时不会越界
  assert.equal(paging.planNextLimit(200, 260), 260);
});

test("已显示的行数与渲染切片用同一个口径（表里不会比文字多一行）", () => {
  const rows = Array.from({ length: 260 }, (_, i) => i);
  assert.deepEqual(paging.planVisibleRows(rows, 200), rows.slice(0, 200));
  assert.deepEqual(paging.planVisibleRows(rows, 400), rows);
  assert.equal(paging.planVisibleRows(rows, 200).length, 200);
  // 渲染出的行数 = 底部文字里的 N
  assert.equal(paging.planVisibleRows(rows, 9999).length, 260);
});

test("是否截断：决定底部显示哪一种口径", () => {
  assert.equal(paging.planIsTruncated({ shown: 200, total: 5000 }), true);
  assert.equal(paging.planIsTruncated({ shown: 260, total: 260 }), false);
  assert.equal(paging.planIsTruncated({ shown: 0, total: 0 }), false);
});

test("边界：空计划 / 脏 limit 都落到第一页而不是抛错", () => {
  assert.equal(paging.planVisibleLimit(200, 0), 0);
  assert.equal(paging.planMoreRemaining(200, 0), 0);
  assert.equal(paging.planNextLimit(200, 0), 0);
  assert.equal(paging.planVisibleLimit(Number.NaN, 5000), 200);
  assert.equal(paging.planVisibleLimit(-5, 5000), 200);
  assert.equal(paging.planMoreRemaining(Number.NaN, 0), 0);
  assert.equal(paging.planVisibleRows([], 200).length, 0);
});
