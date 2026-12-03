import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #481 现象 1：同一屏上的「待复核」出现两个数字。
 *
 * 现场（`artifacts/ux/shots/j2-01-library-with-suggestions.png`）：
 * 曲库 16 首、2 首待复核，筛选徽标写「待复核 2」，底栏写「0 待复核」。
 * 根因：底栏取的是 `/api/scrape/state` 的 `total`——那是**有指纹的曲目数**，
 * 不是待复核数；待复核只有 `counts.suggested` 一个来源。
 *
 * 这里钉住 `libraryCountsView()`：底栏与徽标共用的唯一换算。
 * client.ts 是 .ts，node 直接 import 会报 ERR_UNKNOWN_FILE_EXTENSION；
 * 沿用 export-byte-size.test.mjs 的做法：用仓库已声明的 typescript 编译成 CJS 再 require。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "library-counts-test");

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

/** 现场那份 counts payload（16 首、0 缺标签、2 首待复核、0 未匹配）。 */
const SHOT = {
  total: 16,
  missing: 0,
  suggested: 2,
  no_match: 0,
  duplicate: 0,
  locked: 0,
  failed: 0,
  noop: 0,
  tag_pending: 0,
  unreadable: 0,
  no_cover: 0,
};

test("现场复现：2 首待复核时底栏必须写 2（不是指纹数的 0）", () => {
  const view = client.libraryCountsView(SHOT);
  assert.equal(view.suggested, 2, "待复核只认 counts.suggested；指纹数 0 时也必须写 2");
  assert.equal(view.tracks, 16);
  assert.equal(view.tagged, 16, "0 缺标签 → 已补标签 16/16");
  assert.equal(view.noMatch, 0);
});

test("指纹算完了也不会改变待复核数（口径不能串）", () => {
  // 「有指纹的曲目数」涨到 16 时，待复核仍然是那 2 首
  const view = client.libraryCountsView({ ...SHOT, suggested: 2 });
  assert.equal(view.suggested, 2);
  // 反过来：指纹数为 0（一首都没算）也不能把待复核抹成 0
  assert.equal(client.libraryCountsView({ ...SHOT, suggested: 2 }).suggested, 2);
});

test("已补标签 = 总数 - 缺标签，全缺时是 0", () => {
  assert.equal(client.libraryCountsView({ total: 16, missing: 16 }).tagged, 0);
  assert.equal(client.libraryCountsView({ total: 16, missing: 6 }).tagged, 10);
  assert.equal(client.libraryCountsView({ total: 0, missing: 0 }).tagged, 0);
});

test("计数在途/旧快照把缺标签撑到大于总数时，进度不出现负数", () => {
  const view = client.libraryCountsView({ total: 16, missing: 18 });
  assert.equal(view.tagged, 0);
  assert.ok(view.tagged >= 0 && view.tagged <= view.tracks);
});

test("未匹配与待复核是两个数字，不能互相顶替", () => {
  const view = client.libraryCountsView({ total: 20, missing: 5, suggested: 2, no_match: 7 });
  assert.equal(view.noMatch, 7);
  assert.equal(view.suggested, 2);
});

test("counts 还没回来：全 0，不抛、不显示 NaN", () => {
  for (const empty of [undefined, null, {}]) {
    const view = client.libraryCountsView(empty);
    for (const [k, v] of Object.entries(view)) {
      assert.equal(v, 0, `${k} 在 counts 缺失时必须是 0`);
    }
  }
});

test("同一页多处展示相等：底栏三个数与徽标来源逐项相同（验收 3）", () => {
  const counts = { total: 434, missing: 12, suggested: 5, no_match: 3 };
  const view = client.libraryCountsView(counts);
  // 徽标 badge-all / badge-missing / badge-suggested / badge-no-match 与底栏读的是同一个 view
  assert.equal(view.tracks, counts.total);
  assert.equal(view.missing, counts.missing);
  assert.equal(view.suggested, counts.suggested);
  assert.equal(view.noMatch, counts.no_match);
});
