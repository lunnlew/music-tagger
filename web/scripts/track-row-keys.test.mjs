import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #487 验收 2：曲目行的键盘映射（Enter 打开 / Space 勾选）。
 *
 * 这里是行为的唯一来源；组件只负责把返回值接到 onOpen / onToggle。
 * trackRowKeys.ts 是 .ts，node 直接 import 会报 ERR_UNKNOWN_FILE_EXTENSION，
 * 沿用 library-counts-view.test.mjs 的做法：用仓库已声明的 typescript 编成 CJS 再 require。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "track-row-keys-test");
const SRC_FILE = path.join(SRC, "features", "library", "trackRowKeys.ts");

function compileKeys() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const program = ts.createProgram([SRC_FILE], {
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
      "trackRowKeys.ts 编译失败：\n" +
        ts.formatDiagnosticsWithColorAndContext(diagnostics, {
          getCanonicalFileName: (f) => f,
          getCurrentDirectory: () => SRC,
          getNewLine: () => "\n",
        }),
    );
  }
  // web/package.json 是 "type": "module"，编译产物要按 CJS 解释 → 临时目录自带 package.json
  fs.writeFileSync(path.join(OUT, "package.json"), JSON.stringify({ type: "commonjs" }), "utf8");
  return path.join(OUT, "features", "library", "trackRowKeys.js");
}

const require = createRequire(import.meta.url);
const keys = require(compileKeys());

after(() => {
  fs.rmSync(OUT, { recursive: true, force: true });
});

test("Enter 打开曲目详情", () => {
  assert.equal(keys.trackRowKeyAction({ key: "Enter" }), "open");
});

test("Space 勾选/取消勾选（两种 key 名都认）", () => {
  assert.equal(keys.trackRowKeyAction({ key: " " }), "toggle");
  assert.equal(keys.trackRowKeyAction({ key: "Spacebar" }), "toggle");
});

test("普通字符键不抢：输入、滚动、快捷键都不受影响", () => {
  for (const key of ["a", "ArrowDown", "PageDown", "Home", "End", "Tab", "Escape"]) {
    assert.equal(keys.trackRowKeyAction({ key }), "ignore", `${key} 不应触发行动作`);
  }
});

test("带 Alt/Ctrl/Meta 的组合留给浏览器与系统", () => {
  // Ctrl+Enter / ⌘+Enter 在浏览器里是「新标签打开」，行组件不能吞掉；
  // Alt+Space 是窗口菜单键。
  assert.equal(keys.trackRowKeyAction({ key: "Enter", ctrlKey: true }), "ignore");
  assert.equal(keys.trackRowKeyAction({ key: "Enter", metaKey: true }), "ignore");
  assert.equal(keys.trackRowKeyAction({ key: " ", altKey: true }), "ignore");
});
