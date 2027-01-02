import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * 改路径失败时界面必须显示后端 `message`（原因 + 建议），而不是丢掉原因
 * 只显示「HTTP 409」。
 *
 * 断言分两半：
 *  ① `ApiError` 解析后端统一错误体 `{"code":2,"message":"..."}`，`apiErrorNotice`
 *    在 409/400 时展示 message，无 message / 非 JSON 时才回退 HTTP 状态；
 *  ② 设置页「库与根」的改路径分支真的走这个 helper（不是把 `HTTP ${e.status}`
 *    拼回来）。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "api-error-notice-test");

// client.ts 顶层会读 window（判断是否 Tauri 壳）
globalThis.window = { __MT_TOKEN__: undefined, __MT_BASE__: undefined };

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
  fs.writeFileSync(path.join(OUT, "package.json"), JSON.stringify({ type: "commonjs" }), "utf8");
  return path.join(OUT, "api", "client.js");
}

const require = createRequire(import.meta.url);
const client = require(compileClient());

after(() => {
  fs.rmSync(OUT, { recursive: true, force: true });
});

const REASON = "目标目录在已注册根 X:\\video 之下，嵌套根会被拒。请改选并列的目录";

test("ApiError 解析后端 message，界面不再只剩 HTTP 409", () => {
  const err = new client.ApiError(409, JSON.stringify({ code: 2, message: REASON }));
  assert.equal(err.serverMessage, REASON);
  const notice = client.apiErrorNotice(err, "改路径失败");
  assert.equal(notice, `改路径失败：${REASON}`, "必须展示后端原因与建议");
  assert.doesNotMatch(notice, /HTTP 409/, "有后端 message 时不能只显示状态码");
});

test("400 未填路径同样展示后端原因", () => {
  const err = new client.ApiError(
    400,
    JSON.stringify({ code: 2, message: "路径不能为空：请填写新的根目录路径" }),
  );
  assert.equal(
    client.apiErrorNotice(err, "改路径失败"),
    "改路径失败：路径不能为空：请填写新的根目录路径",
  );
});

test("非 JSON 错误体 / 空 message 回退到 HTTP 状态码", () => {
  const plain = new client.ApiError(409, "client error");
  assert.equal(plain.serverMessage, "");
  assert.equal(client.apiErrorNotice(plain, "改路径失败"), "改路径失败：HTTP 409");

  const noMsg = new client.ApiError(409, JSON.stringify({ code: 2, message: "  " }));
  assert.equal(noMsg.serverMessage, "");
  assert.equal(client.apiErrorNotice(noMsg, "改路径失败"), "改路径失败：HTTP 409");
});

test("网络层失败（非 ApiError）仍提示后端不可达", () => {
  assert.equal(client.apiErrorNotice(new Error("boom"), "改路径失败"), "改路径失败：后端不可达");
});

test("设置页改路径分支使用 apiErrorNotice，不再硬拼 HTTP 状态", () => {
  const src = fs.readFileSync(
    path.join(SRC, "features", "settings", "SettingsLibraryPage.tsx"),
    "utf8",
  );
  const changeRoot = src.match(/const changeRoot = async \(from: string\) => \{[\s\S]*?\n  \};/);
  assert.ok(changeRoot, "找到 changeRoot 实现");
  assert.match(
    changeRoot[0],
    /setNotice\(apiErrorNotice\(e, "改路径失败"\)\)/,
    "改路径失败必须展示后端 message",
  );
  assert.doesNotMatch(
    changeRoot[0],
    /改路径失败：HTTP \$\{e\.status\}/,
    "不能再退回只显示状态码",
  );
});
