import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #913：缺口清单以前只请求一次 200 条，头部显示的又是**已加载条数** —— 真实库里上万条的缺口
 * 后面那些曲目在界面上永远看不到，也没有任何提示（静默截断）。这条钉住分页的两半：
 *
 *  ① 纯判定（`src/lib/gapsList.ts`）：还有没有下一页、offset 怎么前进、追加时怎么去重；
 *  ② 请求（`src/api/client.ts`）：第二页真的把 `offset` 发出去 —— 只放大 `limit` 会被后端
 *     `clamp(1, 500)` 夹回来，列表不会变长。
 *
 * 与 `export-fields.test.mjs` 同一套做法：`.ts` 用仓库已声明的 typescript 编成 CJS 再 require。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "gaps-list-paging-test");

// client.ts 顶层会读 window（判断是否 Tauri 壳）
globalThis.window = { __MT_TOKEN__: undefined, __MT_BASE__: undefined };

function compile() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const program = ts.createProgram(
    [path.join(SRC, "lib", "gapsList.ts"), path.join(SRC, "api", "client.ts")],
    {
      outDir: OUT,
      rootDir: SRC,
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
      esModuleInterop: true,
      skipLibCheck: true,
      noEmitOnError: false,
      strict: true,
      isolatedModules: true,
    },
  );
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
  return {
    gapsList: req(path.join(OUT, "lib", "gapsList.js")),
    client: req(path.join(OUT, "api", "client.js")),
  };
}

const { gapsList, client } = compile();

after(() => {
  fs.rmSync(OUT, { recursive: true, force: true });
});

test("还有多少条没取回来：按这一类缺口的真实总数算，不看已加载条数", () => {
  assert.deepEqual(gapsList.gapsMoreHint({ loaded: 200, total: 5832, loadingMore: false }), {
    show: true,
    remaining: 5632,
  });
  // 恰好取完 ⇒ 按钮消失
  assert.deepEqual(gapsList.gapsMoreHint({ loaded: 5832, total: 5832, loadingMore: false }), {
    show: false,
    remaining: 0,
  });
  // 这一类没有缺口
  assert.deepEqual(gapsList.gapsMoreHint({ loaded: 0, total: 0, loadingMore: false }), {
    show: false,
    remaining: 0,
  });
  // 统计取不到时不瞎猜（卡片区那时已经给了可重试的失败态）
  assert.deepEqual(gapsList.gapsMoreHint({ loaded: 200, total: undefined, loadingMore: false }), {
    show: false,
    remaining: 0,
  });
  // 正在取下一页时不重复给按钮（否则连点会用同一个 offset 请求两次）
  assert.equal(gapsList.gapsMoreHint({ loaded: 200, total: 5832, loadingMore: true }).show, false);
});

test("offset 按已加载行数前进，不是按页数 × 200", () => {
  assert.equal(gapsList.gapsNextOffset(0), 0);
  assert.equal(gapsList.gapsNextOffset(200), 200);
  // 翻页期间有人修好两条，上一页变短：按行数算才不会跳过记录
  assert.equal(gapsList.gapsNextOffset(198), 198);
  assert.equal(gapsList.gapsNextOffset(-5), 0);
  assert.equal(gapsList.gapsNextOffset(Number.NaN), 0);
});

test("追加按行键去重：孤儿文件没有 track_id，只按它去重会把磁盘上的文件折叠成一条", () => {
  // orphan_file 的行全是 track_id = 0，靠 rel_path 区分
  const first = [
    { track_id: 0, rel_path: "a.flac" },
    { track_id: 0, rel_path: "b.flac" },
  ];
  const second = [{ track_id: 0, rel_path: "c.flac" }];
  assert.deepEqual(
    gapsList.appendGapPage(first, second).map((r) => r.rel_path),
    ["a.flac", "b.flac", "c.flac"],
  );

  // 曲目行按 track_id 去重：翻页期间有人修好一条，第二页会与第一页重叠一行
  const p1 = [
    { track_id: 11, rel_path: "x.flac" },
    { track_id: 12, rel_path: "y.flac" },
  ];
  const p2 = [
    { track_id: 12, rel_path: "y.flac" },
    { track_id: 13, rel_path: "z.flac" },
  ];
  assert.deepEqual(
    gapsList.appendGapPage(p1, p2).map((r) => r.track_id),
    [11, 12, 13],
  );
});

test("第二页请求把 offset 发出去（只放大 limit 会被后端夹回来）", async () => {
  const sent = [];
  globalThis.fetch = async (url) => {
    sent.push(String(url));
    return {
      ok: true,
      status: 200,
      headers: { get: () => "application/json" },
      json: async () => ({ items: [] }),
      text: async () => "",
    };
  };

  await client.gapsApi.items(7, "no_cover", 200, 200);
  assert.equal(sent.length, 1);
  assert.match(
    sent[0],
    /\/api\/libraries\/7\/gaps\/no_cover\?limit=200&offset=200$/,
    "第二页必须带 offset=200",
  );

  // 老调用方（只给 libraryId 与 kind）仍然是第一页
  await client.gapsApi.items(7, "no_cover");
  assert.match(sent[1], /limit=200&offset=0$/, "默认 offset 必须是 0");

  await client.gapsApi.items(7, "orphan_file", 200, 400);
  assert.match(sent[2], /limit=200&offset=400$/, "第三页 offset 继续前进");
});
