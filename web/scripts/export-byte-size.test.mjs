import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #481：导出提示的字节数必须等于用户真正拿到的文件大小。
 *
 * 现象（2026-12-03 真实运行）：导出页写「已请求导出：1,155 字节」，
 * 磁盘上的文件是 1,427 字节。根因是 `exportApi.download()` 返回 `text.length`
 * —— JS 字符串长度是 UTF-16 码元数，中文每字 1 个码元、落盘却是 3 个 UTF-8 字节。
 *
 * 这里钉住三件事：
 *   1. 返回值等于交给浏览器下载的 Blob 的 size（即用户实际拿到的字节数）；
 *   2. 含中文/emoji 时，返回值不等于字符数（防退回 `text.length`）；
 *   3. 纯 ASCII 时两者相等（不把 ASCII 也改坏）。
 *
 * client.ts 是 .ts，node 直接 import 会报 ERR_UNKNOWN_FILE_EXTENSION；
 * 沿用 tracks-empty-state.test.mjs 的做法：用仓库已声明的 typescript 编译成 CJS 再 require。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "export-byte-test");

// client.ts 顶层会读 window（判断是否 Tauri 壳）；下载路径会读 document 与 URL。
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

/** 让 exportApi.download 走一遍真实路径：stub fetch / Blob 下载锚点。 */
function downloadWith(text) {
  let handedToBrowser = null;
  let clicked = null;

  globalThis.fetch = async () => ({
    ok: true,
    status: 200,
    headers: { get: () => "text/csv; charset=utf-8" },
    text: async () => text,
  });
  globalThis.document = {
    createElement: () => {
      const a = {
        href: "",
        download: "",
        click() {
          clicked = { href: a.href, download: a.download };
        },
      };
      return a;
    },
  };
  URL.createObjectURL = (blob) => {
    handedToBrowser = blob;
    return "blob:test";
  };
  URL.revokeObjectURL = () => {};

  return client.exportApi.download("csv", "music-shelf.csv").then((n) => ({
    reported: n,
    blob: handedToBrowser,
    clicked,
  }));
}

const CJK_CSV = "路径,标题,艺术家\nE:\\Music\\周杰伦\\七里香.flac,七里香,周杰伦\n";
const EMOJI_CSV = "path,title\nE:\\Music\\a.flac,晴天 ☀️🎵\n";
const ASCII_CSV = "path,title\nE:\\Music\\a.flac,Sunny Day\n";

test("中文导出：报的字节数等于交给浏览器的 Blob 大小", async () => {
  const { reported, blob } = await downloadWith(CJK_CSV);
  assert.ok(blob, "必须真的把内容交给浏览器下载");
  assert.equal(reported, blob.size, "报的字节数必须是落盘大小（UTF-8）");
  assert.equal(reported, Buffer.byteLength(CJK_CSV, "utf8"));
});

test("中文导出：不能退回字符数（UTF-16 码元）", async () => {
  const { reported } = await downloadWith(CJK_CSV);
  assert.notEqual(reported, CJK_CSV.length, "text.length 是码元数，不是字节数");
  assert.ok(reported > CJK_CSV.length, "中文按 3 字节算，必须比码元数大");
});

test("emoji（4 字节、2 个码元）也按字节数报", async () => {
  const { reported, blob } = await downloadWith(EMOJI_CSV);
  assert.equal(reported, blob.size);
  assert.equal(reported, Buffer.byteLength(EMOJI_CSV, "utf8"));
  assert.notEqual(reported, EMOJI_CSV.length);
});

test("纯 ASCII 导出：字节数不变（不把常见路径改坏）", async () => {
  const { reported, blob } = await downloadWith(ASCII_CSV);
  assert.equal(reported, ASCII_CSV.length);
  assert.equal(reported, blob.size);
});

test("下载锚点用的是传入的文件名", async () => {
  const { clicked } = await downloadWith(ASCII_CSV);
  assert.equal(clicked.download, "music-shelf.csv");
  assert.ok(clicked.href.startsWith("blob:"), "必须走 blob: URL 下载");
});
