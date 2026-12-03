import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #480：曲目表空态必须分语境。
 *
 * 现象：库里有曲目，只要当前筛选（/locks、/duplicates、任意 ?smart=*、待写盘写完）
 * 命中 0，表格就显示「这个库还没有曲目。给它添加根目录并扫描后…」——用户会以为库丢了。
 *
 * 这里钉住 `tracksEmptyCopy()` 的判定：
 *   - 库真的空 → 加根目录引导
 *   - 有曲目、但筛选/搜索 0 命中 → 「没有符合当前筛选的曲目」+ 清除入口
 *   - 待写盘 0 → 任务语境文案
 *
 * 组件是 .tsx，node 直接 import 会报 ERR_UNKNOWN_FILE_EXTENSION；沿用
 * browse-view.test.mjs 的做法：用仓库已声明的 typescript 把 Sidebar.tsx 编译成 CJS 再 require。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "tracks-empty-test");

// getLang() 读 localStorage；node 里给最小桩。
globalThis.localStorage = {
  getItem: () => null,
  setItem: () => {},
  removeItem: () => {},
  clear: () => {},
  key: () => null,
  length: 0,
};

/** 把 Sidebar.tsx 编译成 CJS，返回编译产物路径。 */
function compileSidebar() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const program = ts.createProgram([path.join(SRC, "features", "library", "Sidebar.tsx")], {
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
      "Sidebar.tsx 编译失败：\n" +
        ts.formatDiagnosticsWithColorAndContext(diagnostics, {
          getCanonicalFileName: (f) => f,
          getCurrentDirectory: () => SRC,
          getNewLine: () => "\n",
        }),
    );
  }
  // web/package.json 是 "type": "module"，编译产物要按 CJS 解释 → 临时目录自带 package.json
  fs.writeFileSync(path.join(OUT, "package.json"), JSON.stringify({ type: "commonjs" }), "utf8");
  return path.join(OUT, "features", "library", "Sidebar.js");
}

const require = createRequire(import.meta.url);
const sidebar = require(compileSidebar());

after(() => {
  fs.rmSync(OUT, { recursive: true, force: true });
});

const ZH = "zh-Hans";

test("库真的空：引导添加根目录，不给清除筛选", () => {
  const copy = sidebar.tracksEmptyCopy({ total: 0, libraryTotal: 0, filter: "all" }, ZH);
  assert.ok(copy, "空库必须有空态");
  assert.equal(copy.kind, "no-library");
  assert.ok(copy.text.includes("添加根目录"), "空库文案要引导添加根目录");
  assert.equal(copy.showClear, false, "空库没有可清除的筛选");
});

test("有曲目但 /locks 命中 0：文案指向筛选，并给清除入口", () => {
  // /locks 路由会重定向到 /library?smart=locked —— 即 filter="locked"
  const copy = sidebar.tracksEmptyCopy({ total: 0, libraryTotal: 14, filter: "locked" }, ZH);
  assert.ok(copy);
  assert.equal(copy.kind, "no-match");
  assert.equal(copy.text, "没有符合当前筛选的曲目");
  assert.equal(copy.showClear, true);
  assert.ok(!copy.text.includes("添加根目录"), "有曲目时不能再让用户去加根目录");
});

test("有曲目但 /duplicates 命中 0：同样走筛选语境", () => {
  const copy = sidebar.tracksEmptyCopy({ total: 0, libraryTotal: 14, filter: "duplicate" }, ZH);
  assert.equal(copy.kind, "no-match");
  assert.equal(copy.showClear, true);
});

test("曲库任意 ?smart=* 命中 0：统一走筛选语境", () => {
  for (const filter of ["missing", "no_match", "suggested", "no_cover", "locked", "duplicate"]) {
    const copy = sidebar.tracksEmptyCopy({ total: 0, libraryTotal: 1, filter }, ZH);
    assert.equal(copy.kind, "no-match", `${filter} 命中 0 时应提示筛选无结果，而不是库为空`);
    assert.equal(copy.text, "没有符合当前筛选的曲目");
  }
});

test("待写盘写完（pending_write 命中 0）：任务语境，不吓人", () => {
  const copy = sidebar.tracksEmptyCopy({ total: 0, libraryTotal: 14, filter: "pending_write" }, ZH);
  assert.ok(copy);
  assert.equal(copy.kind, "task");
  assert.equal(copy.text, "没有待写盘的曲目");
  assert.equal(copy.showClear, true);
});

test("有结果时不显示空态", () => {
  for (const total of [1, 14]) {
    assert.equal(sidebar.tracksEmptyCopy({ total, libraryTotal: 14, filter: "all" }, ZH), null);
    assert.equal(sidebar.tracksEmptyCopy({ total, libraryTotal: 14, filter: "locked" }, ZH), null);
  }
});

test("英文语境下空库与筛选无结果也要分得开", () => {
  const empty = sidebar.tracksEmptyCopy({ total: 0, libraryTotal: 0, filter: "all" }, "en");
  const match = sidebar.tracksEmptyCopy({ total: 0, libraryTotal: 14, filter: "locked" }, "en");
  assert.ok(empty.text !== match.text, "空库与筛选无结果必须是两句不同的话");
  assert.equal(match.text, "No tracks match the current filter");
});
