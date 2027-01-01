import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #954：导入向导第 3 步「样例值」旧写法只取 `parsed[0]`，第一行空的列
 * 会显示「—」，用户据此以为列映射错了。这条测试把纯函数钉在「整列第一个
 * 非空值」上，和 `import-plan-paging.test.mjs` 同一套做法：.ts 编成 CJS 再 require。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "column-samples-test");

function compile() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const program = ts.createProgram([path.join(SRC, "features", "import1", "columnSamples.ts")], {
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
  return createRequire(import.meta.url)(path.join(OUT, "features", "import1", "columnSamples.js"));
}

const { columnSamples } = compile();

test("第一行某列为空时取后面第一个非空值", () => {
  const rows = [
    ["晚风", "", ""],
    ["麦浪", "", "华语"],
    ["长夜将明", "USRC17607839", "华语"],
  ];
  assert.deepEqual(columnSamples(["title", "isrc", "language"], rows), ["晚风", "USRC17607839", "华语"]);
});

test("整列都空才返回空串（界面继续显示破折号）", () => {
  assert.deepEqual(columnSamples(["title", "isrc"], [["晚风", ""], ["麦浪", ""]]), ["晚风", ""]);
  assert.deepEqual(columnSamples(["title"], []), [""]);
});

test("纯空白单元格不算非空值", () => {
  assert.deepEqual(columnSamples(["genre"], [["  "], ["\t"], ["流行"]]), ["流行"]);
});

test("短行按空处理、不越界，列顺序与表头一一对应", () => {
  const samples = columnSamples(["path", "title", "artist", "year"], [["t1.flac"], ["t2.flac", "麦浪", "顾云舟", "2004"]]);
  assert.deepEqual(samples, ["t1.flac", "麦浪", "顾云舟", "2004"]);
  assert.equal(samples.length, 4);
});
