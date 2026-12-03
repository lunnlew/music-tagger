import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #490 匹配页可信度：右栏卡片不能把「有候选但未选中」冒充成「0 分 / 暂无候选」，
 * 来源标注必须取候选自身的 `source`。
 *
 * 现场：后端判 `ambiguous`、用户还没选时，左栏列着 8 条候选，右栏写 `0/100` +
 * 「暂无候选」，状态条写死「来自 /api/match（MusicBrainz）」，而那 8 条其实
 * 全来自 netease 兜底。
 *
 * client.ts 是 .ts，node 直接 import 会报 ERR_UNKNOWN_FILE_EXTENSION；
 * 沿用 library-counts-view.test.mjs 的做法：用仓库已声明的 typescript 编译成 CJS 再 require。
 * 这两个函数必须真的存在——在 base 上直接调用会 TypeError 红。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "match-trust-test");

function compileClient() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const program = ts.createProgram([path.join(SRC, "api", "client.ts")], {
    outDir: OUT,
    rootDir: SRC,
    module: ts.ModuleKind.CommonJS,
    target: ts.ScriptTarget.ES2022,
    jsx: ts.JsxEmit.ReactJSX,
    esModuleInterop: true,
    skipLibCheck: true,
    noEmitOnError: false,
    strict: true,
    noUnusedLocals: true,
    noUnusedParameters: true,
    noFallthroughCasesInSwitch: true,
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
      "client.ts 编译失败：\n" +
        ts.formatDiagnosticsWithColorAndContext(diagnostics, {
          getCanonicalFileName: (f) => f,
          getCurrentDirectory: () => SRC,
          getNewLine: () => "\n",
        }),
    );
  }
  // web/package.json 是 "type": "module"，编译产物要按 CJS 解释 → 临时目录自带 package.json
  fs.writeFileSync(path.join(OUT, "package.json"), JSON.stringify({ type: "commonjs" }), "utf8");
  return path.join(OUT, "api", "client.js");
}

const require = createRequire(import.meta.url);
const client = require(compileClient());

after(() => {
  fs.rmSync(OUT, { recursive: true, force: true });
});

test("8 条候选但用户还没选：右栏是「请先选一个候选」，不是 0 分 / 暂无候选", () => {
  // ambiguous 时 MatchPage 传 activeIdx = -1、selectedScore = null
  const view = client.matchPickView(8, -1, null);
  assert.equal(view.badge, "pick");
  assert.equal(view.scoreText, "—", "没选不能用 0 分冒充");
  assert.equal(view.candidateCount, 8, "候选数必须等于左栏实际列出的 8 条");
  assert.equal(view.selectedNo, 0, "没选时不能显示「选中 #1」");
  assert.equal(view.barPct, 0);
});

test("选中第 2 个候选、分数 0.7321：73 分，选中编号 2", () => {
  const view = client.matchPickView(8, 1, 0.7321);
  assert.equal(view.badge, "scored");
  assert.equal(view.scoreText, "73", "0.7321 → 四舍五入 73");
  assert.equal(view.barPct, 73);
  assert.equal(view.candidateCount, 8);
  assert.equal(view.selectedNo, 2, "selectedIndex 是 0 基，展示是 1 基");
});

test("分数越界时进度条 clamp 在 0..100", () => {
  assert.equal(client.matchPickView(3, 0, 1.4).barPct, 100);
  assert.equal(client.matchPickView(3, 0, -0.2).barPct, 0);
  assert.equal(client.matchPickView(3, 0, -0.2).scoreText, "0");
});

test("候选来源混合：去重并按首次出现顺序", () => {
  const summary = client.matchSourceSummary([
    { source: "musicbrainz" },
    { source: "netease" },
    { source: "netease" },
    { source: "" },
  ]);
  assert.deepEqual(summary.sources, ["musicbrainz", "netease"]);
  assert.equal(summary.mixed, true);
});

test("单一来源（含重复）不算混合", () => {
  const summary = client.matchSourceSummary([{ source: "netease" }, { source: "netease" }, { source: " " }]);
  assert.deepEqual(summary.sources, ["netease"]);
  assert.equal(summary.mixed, false);
});

test("候选缺失 / 空数组 / 元素没有 source：空来源、不抛", () => {
  for (const input of [null, undefined, []]) {
    const summary = client.matchSourceSummary(input);
    assert.deepEqual(summary.sources, []);
    assert.equal(summary.mixed, false);
  }
  const noSource = client.matchSourceSummary([{}, { source: null }, { source: "  " }]);
  assert.deepEqual(noSource.sources, []);
  assert.equal(noSource.mixed, false);
});

test("0 条候选：none + —，不显示分数", () => {
  const view = client.matchPickView(0, 0, null);
  assert.equal(view.badge, "none");
  assert.equal(view.scoreText, "—");
  assert.equal(view.candidateCount, 0);
  assert.equal(view.selectedNo, 0);
  assert.equal(view.barPct, 0);
});
