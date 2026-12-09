import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #957 / R78：导出页的列勾选只对 CSV 生效。
 *
 * 页面在非 CSV 格式下曾继续显示「已选 N / M · 只对 CSV / JSON 生效」，
 * 好像勾选对 JSON 也有用；实际 JSON / M3U8 / .mtlib 恒导出各自的全集。
 * 这条钉住判据本身，页面据此隐藏「已选 N 列」并禁用 chip。
 *
 * 与 `export-fields.test.mjs` 同一套做法：`.ts` 用仓库已声明的 typescript 编成 CJS 再 require。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "export-field-scope-test");

function compile() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const program = ts.createProgram([path.join(SRC, "features", "export1", "exportFieldScope.ts")], {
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
  return req(path.join(OUT, "features", "export1", "exportFieldScope.js"));
}

const scope = compile();

after(() => {
  fs.rmSync(OUT, { recursive: true, force: true });
});

test("只有 CSV 按勾选裁剪列", () => {
  assert.equal(scope.fieldSelectionApplies("CSV"), true, "CSV 必须按勾选列导出");
});

test("JSON / M3U8 / .mtlib 恒导出各自全集，勾选对其不生效", () => {
  for (const format of ["JSON", "M3U", "LIB"]) {
    assert.equal(
      scope.fieldSelectionApplies(format),
      false,
      `${format} 不按列勾选裁剪；页面不能再说「已选 N 列」对它生效`,
    );
  }
});

test("大小写不匹配 / 空串 / 未知格式一律按「不生效」处理（不猜）", () => {
  for (const format of ["csv", "", "XML", " CS V"]) {
    assert.equal(scope.fieldSelectionApplies(format), false);
  }
});
