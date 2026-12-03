import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #482 验收「通知可点击直达结果」：点通知要去到结果所在的页面，而不是只把红点消掉。
 *
 * 后端 notification 表只有 sev/title/body（没有链接字段），#482 的范围又是「后端无改动」，
 * 所以「文案 → 目标页」的映射在前端（NotificationBell.notificationTarget）。这里钉住这张表：
 * 认知范围内的四类通知各自去哪，以及认不出来的兜底。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "notification-target-test");

globalThis.localStorage = {
  getItem: () => null,
  setItem: () => {},
  removeItem: () => {},
  clear: () => {},
  key: () => null,
  length: 0,
};

/** 编成 CJS 再 require（node 直接 import .tsx 会报 ERR_UNKNOWN_FILE_EXTENSION）。 */
function compile() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const program = ts.createProgram([path.join(SRC, "components", "NotificationBell.tsx")], {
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
    moduleResolution: ts.ModuleResolutionKind.Node10,
  });
  const emitted = program.emit();
  const diagnostics = [
    ...program.getSyntacticDiagnostics(),
    ...program.getSemanticDiagnostics(),
    ...emitted.diagnostics,
  ];
  if (diagnostics.length) {
    throw new Error(
      "NotificationBell.tsx 编译失败：\n" +
        ts.formatDiagnosticsWithColorAndContext(diagnostics, {
          getCanonicalFileName: (f) => f,
          getCurrentDirectory: () => SRC,
          getNewLine: () => "\n",
        }),
    );
  }
  fs.writeFileSync(path.join(OUT, "package.json"), JSON.stringify({ type: "commonjs" }), "utf8");
  return path.join(OUT, "components", "NotificationBell.js");
}

const require = createRequire(import.meta.url);
const bell = require(compile());

after(() => {
  fs.rmSync(OUT, { recursive: true, force: true });
});

test("扫描类通知：点开去曲库表（扫描结果就在那儿）", () => {
  for (const title of ["扫描完成", "扫描已取消", "扫描失败"]) {
    assert.equal(bell.notificationTarget(title), "/library", `${title} 应直达曲库`);
  }
});

test("复核 / 冲突类通知：点开去复核页", () => {
  for (const title of ["有新的复核建议", "多源字段冲突"]) {
    assert.equal(bell.notificationTarget(title), "/review", `${title} 应直达复核页`);
  }
});

test("认不出来的通知：去任务中心，而不是留在原地", () => {
  for (const title of ["任务已取消", "熔断", "", "something else"]) {
    assert.equal(bell.notificationTarget(title), "/jobs", `${title} 应兜底到任务中心`);
  }
});

test("「任务已取消」不能被当成扫描通知（前缀是「任务」不是「扫描」）", () => {
  assert.notEqual(bell.notificationTarget("任务已取消"), "/library");
});
