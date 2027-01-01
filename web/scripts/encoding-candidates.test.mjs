import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #912：编码体检页的歧义行要能「看见候选、选一个」。
 *
 * 后端 `POST /api/encoding/scan` 早就把歧义候选写进 `candidates`（`"<编码>: <文本>"`），
 * 但客户端把整行原样透传，页面只认识字符串数组、于是干脆不用 —— 歧义行在界面上
 * 既没有编码也没有文本，用户只能干看着。
 *
 * 这条钉住数据入口这一半：`encodingApi.scan()` 必须把候选归一成 `{encoding, text}[]`
 * （页面据此渲染下拉、并知道选中后该写什么）。归一逻辑本身在
 * `src/lib/encodingFix.ts`，它的用例在 `encoding-fix-jobs.test.mjs`。
 *
 * client.ts 是 .ts，node 直接 import 会报 ERR_UNKNOWN_FILE_EXTENSION；
 * 沿用 export-fields.test.mjs 的做法：用仓库已声明的 typescript 编译成 CJS 再 require。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "encoding-candidates-test");

// client.ts 顶层会读 window（判断是否 Tauri 壳）。
globalThis.window = { __MT_TOKEN__: undefined, __MT_BASE__: undefined };

function compileClient() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const program = ts.createProgram([path.join(SRC, "api", "client.ts")], {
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

const baseRow = {
  track_id: 7,
  path: "Artist/Album/01 Song.flac",
  field: "title",
  current: "ÇçÌì",
  proposed: null,
  status: "ambiguous",
};

/** 走一遍真实请求路径：把 /api/encoding/scan 的响应换成给定形状。 */
function scanWith(payload) {
  globalThis.fetch = async () => ({
    ok: true,
    status: 200,
    json: async () => JSON.parse(JSON.stringify(payload)),
  });
  return client.encodingApi.scan();
}

test("scan 把 `<编码>: <文本>` 候选归一成结构化对象", async () => {
  const res = await scanWith({
    rows: [{ ...baseRow, candidates: ["GB18030: 晚风", "BIG5: 晚风"] }],
    scanned: 1,
    repair: 0,
    ambiguous: 1,
  });
  assert.deepEqual(res.rows[0].candidates, [
    { encoding: "GB18030", text: "晚风" },
    { encoding: "BIG5", text: "晚风" },
  ]);
});

test("老服务端不返回 candidates 时是空数组，不是 undefined（页面 map 不能炸）", async () => {
  const res = await scanWith({ rows: [baseRow], scanned: 1, repair: 0, ambiguous: 0 });
  assert.deepEqual(res.rows[0].candidates, []);
});

test("归一不碰别的字段（当前值/建议值/状态原样透传）", async () => {
  const res = await scanWith({
    rows: [{ ...baseRow, candidates: ["cp1252: Café"] }],
    scanned: 3,
    repair: 0,
    ambiguous: 1,
  });
  assert.equal(res.scanned, 3);
  assert.equal(res.rows[0].current, "ÇçÌì");
  assert.equal(res.rows[0].status, "ambiguous");
  assert.equal(res.rows[0].proposed, null);
});
