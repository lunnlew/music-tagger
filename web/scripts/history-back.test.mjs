import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #975：历史版本页的返回按钮要回到「你是从哪来的」，不再一律回曲库。
 *
 * 现场：`HistoryPage` 的返回是写死的 `<Link to="/library">返回曲库</Link>`，而单曲页点
 * 「历史」时已经带了 `state.from=/track/N`（`TrackPage.tsx:1083`）。`components/SmartBack.tsx`
 * 早就实现了这套优先级，但全仓零 import —— 组件写好了却没挂上去。
 *
 * 这里断言的是**按下去会去哪里**（`backTarget` 的 `to`），不是渲染出来的文案：
 * 文案对而目标错，正是这次要修的那个 bug。
 *
 * 与 `match-score-select.test.mjs` 同一套做法：`.ts` 用仓库已声明的 typescript 编成 CJS 再 require。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "history-back-test");

function compile() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const entry = path.join(SRC, "components", "backTarget.ts");
  const program = ts.createProgram([entry], {
    outDir: OUT,
    rootDir: SRC,
    module: ts.ModuleKind.CommonJS,
    moduleResolution: ts.ModuleResolutionKind.Node10,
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
  return req(path.join(OUT, "components", "backTarget.js"));
}

const mod = compile();
const { backTarget } = mod;

after(() => {
  fs.rmSync(OUT, { recursive: true, force: true });
});

test("从单曲页进的历史页：返回目标是那首单曲（不是曲库）", () => {
  const r = backTarget({ pathname: "/history", search: "?track=42" });
  assert.equal(r.to, "/track/42", "父级是单曲页，返回要回到它");
  assert.equal(r.label, "单曲");
  assert.equal(r.fromState, false);
});

test("直接打开历史页：仍然回曲库", () => {
  const r = backTarget({ pathname: "/history", search: "" });
  assert.equal(r.to, "/library");
  assert.equal(r.label, "曲库");
});

test("来源页显式给的 state.from 优先于层级父级", () => {
  const r = backTarget({ pathname: "/history", search: "?track=42", from: "/track/42" });
  assert.equal(r.to, "/track/42");
  assert.equal(r.fromState, true);
  // 来源页正好是层级父级（单曲页 → 历史），按钮文案要读得出「单曲」，不是泛泛的「返回」。
  assert.equal(r.label, "单曲");
});

test("跨模块来源（from 不是层级父级）：按钮文案退回泛称「返回」", () => {
  const r = backTarget({ pathname: "/history", search: "?track=42", from: "/settings" });
  assert.equal(r.to, "/settings", "来源页优先，哪怕它不是父级");
  assert.equal(r.label, "返回", "没有更准确的页名时显示「返回」");
  assert.equal(r.fromState, true);
});

test("state.from 指向自己（当前地址或同路径）：当成没给，退回父级", () => {
  const sameUrl = backTarget({ pathname: "/history", search: "?track=42", from: "/history?track=42" });
  assert.equal(sameUrl.fromState, false, "指向自己的返回键是死键");
  assert.equal(sameUrl.to, "/track/42");

  const samePath = backTarget({ pathname: "/history", search: "?track=42", from: "/history" });
  assert.equal(samePath.fromState, false);
  assert.equal(samePath.to, "/track/42");
});

test("缺少 search / from（老调用点）不抛，按父级处理", () => {
  assert.equal(backTarget({ pathname: "/history" }).to, "/library");
  assert.equal(backTarget({ pathname: "/history", search: undefined, from: null }).to, "/library");
  assert.equal(backTarget({ pathname: "/history", from: "  " }).fromState, false, "空白 from 不算来源");
});

test("层级父级不是写死曲库：单曲 / 导入映射 / 数据源设置各退一层", () => {
  assert.equal(backTarget({ pathname: "/track/42" }).to, "/library");
  assert.equal(backTarget({ pathname: "/import/map" }).to, "/import");
  assert.equal(backTarget({ pathname: "/settings-sources" }).to, "/settings");
});
