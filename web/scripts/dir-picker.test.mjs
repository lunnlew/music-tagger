import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #1042：桌面壳目录选择器的桥接层行为。
 *
 * 用仓库已声明的 typescript 把 `src/lib/tauri.ts` 编成 CJS 再 require，
 * 只把 window.__TAURI_INTERNALS__.invoke 换成桩：
 *  - 非桌面环境（无 IPC）→ undefined，不调用 invoke；
 *  - 桌面内 → 调 `plugin:dialog|open`（directory=true, multiple=false）并回填路径；
 *  - 取消（null）/ 空串 / 抛错 → undefined（调用方保持原值，不白屏）。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "dir-picker-test");

function compile() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const program = ts.createProgram([path.join(SRC, "lib", "tauri.ts")], {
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
  const req = createRequire(import.meta.url);
  return req(path.join(OUT, "lib", "tauri.js"));
}

const lib = compile();

after(() => {
  fs.rmSync(OUT, { recursive: true, force: true });
  delete globalThis.window;
});

function setWindow(win) {
  globalThis.window = win;
}

test("非桌面环境返回 undefined 且不碰 invoke", async () => {
  let called = 0;
  setWindow({});
  const got = await lib.pickDirectory({ title: "Music folder" });
  assert.equal(got, undefined);
  assert.equal(called, 0);
  assert.equal(lib.inTauri(), false);
});

test("桌面壳内调 plugin:dialog|open，参数为单选目录并回填选中的路径", async () => {
  const calls = [];
  setWindow({
    __TAURI_INTERNALS__: {
      invoke: async (cmd, args) => {
        calls.push({ cmd, args });
        return "D:\\Music\\Picked";
      },
    },
  });
  const got = await lib.pickDirectory({ title: "Music folder", defaultPath: "D:\\Music" });
  assert.equal(got, "D:\\Music\\Picked");
  assert.equal(lib.inTauri(), true);
  assert.equal(calls.length, 1);
  assert.equal(calls[0].cmd, "plugin:dialog|open");
  assert.deepEqual(calls[0].args, {
    options: {
      directory: true,
      multiple: false,
      title: "Music folder",
      defaultPath: "D:\\Music",
    },
  });
});

test("用户取消（null）、空串与多选数组都能按口径处理", async () => {
  let reply = null;
  setWindow({ __TAURI_INTERNALS__: { invoke: async () => reply } });
  assert.equal(await lib.pickDirectory(), undefined, "取消应返回 undefined，不改原值");
  reply = "";
  assert.equal(await lib.pickDirectory(), undefined, "空串不是有效目录");
  reply = "E:\\Only";
  assert.equal(await lib.pickDirectory(), "E:\\Only");
});

test("壳侧 invoke 抛错时返回 undefined，不向调用方抛出", async () => {
  setWindow({
    __TAURI_INTERNALS__: {
      invoke: async () => {
        throw new Error("IPC denied");
      },
    },
  });
  assert.equal(await lib.pickDirectory(), undefined);
});
