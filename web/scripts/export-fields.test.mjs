import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #901：导出页的列勾选以前完全不生效。
 *
 * 界面把勾选只存在本地 state 里（`picked` 只用来显示「导出 N 列」），
 * 而 `exportApi.download` / `fetchText` 只发 `{format}`，后端恒用 `CSV_FIELDS`
 * —— 于是「取消勾选流派再导出，CSV 里照样有流派列」。
 *
 * 这条钉住前端这一半：**勾选的列必须真的出现在请求体里**，没勾选/没传时不能凭空多一个
 * `fields` 键（那会改变老调用方的导出结果）。后端那一半在
 * `crates/mt-server/src/tests.rs`（`export_csv_writes_only_the_selected_columns_in_canonical_order`）。
 *
 * client.ts 是 .ts，node 直接 import 会报 ERR_UNKNOWN_FILE_EXTENSION；
 * 沿用 export-byte-size.test.mjs 的做法：用仓库已声明的 typescript 编译成 CJS 再 require。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "export-fields-test");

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

/** 走一遍真实请求路径，把发给 /api/export 的请求体抓出来。 */
function captureRequest(run) {
  let sent = null;
  globalThis.fetch = async (url, init) => {
    sent = { url: String(url), body: JSON.parse(String(init.body)) };
    return {
      ok: true,
      status: 200,
      headers: { get: () => "text/csv; charset=utf-8" },
      text: async () => "path,title\n",
    };
  };
  globalThis.document = {
    createElement: () => ({
      href: "",
      download: "",
      click() {},
    }),
  };
  URL.createObjectURL = () => "blob:test";
  URL.revokeObjectURL = () => {};
  return run().then(() => sent);
}

test("下载 CSV 时把勾选的列传给后端（列不出来就修不好「取消勾选无效」）", async () => {
  const sent = await captureRequest(() =>
    client.exportApi.download("csv", "music-shelf.csv", ["path", "title", "bpm"]),
  );
  assert.equal(sent.url.endsWith("/api/export"), true, "必须打到 /api/export");
  assert.deepEqual(sent.body, { format: "csv", fields: ["path", "title", "bpm"] });
});

test("预览 CSV 时同样带上勾选列（预览和下载不能两套口径）", async () => {
  const sent = await captureRequest(() => client.exportApi.fetchText("csv", ["artist"]));
  assert.deepEqual(sent.body, { format: "csv", fields: ["artist"] });
});

test("没传列 / 传空数组时请求体不多一个 fields 键（老调用方导出结果不变）", async () => {
  for (const fields of [undefined, []]) {
    const sent = await captureRequest(() => client.exportApi.download("csv", "music-shelf.csv", fields));
    assert.deepEqual(sent.body, { format: "csv" }, "没有勾选信息时不能发明一个 fields");
  }
});

test("非 CSV 格式即使被传了列也不带上（JSON/M3U8/mtlib 恒导出自己的全集）", async () => {
  const sent = await captureRequest(() => client.exportApi.download("json", "music-shelf.json"));
  assert.deepEqual(sent.body, { format: "json" });
});
