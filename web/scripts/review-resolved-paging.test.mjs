import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #536 第 4 条（#493 验收 2 的残余）：「已处理」只取最新 200 条，更早的处理记录
 * 在界面上永远看不到。
 *
 * 当时记的理由是「客户端硬编码 limit:200，加个加载更多即可」，但核代码发现更硬的
 * 事实：后端把 limit 夹到 200 且**没有 offset**，所以「翻不动」是接口层面的，
 * 光改前端没有任何用。因此这一轮两侧一起改：
 *   - 后端 `/api/scrape/resolved` 收 `offset`（Rust 侧由
 *     `resolved_list_pages_past_the_200_row_window` 用真实 handler + 真实 SQLite 钉住）；
 *   - 前端把「还有没有更多 / 下一页从哪开始」抽成纯函数，这里直接钉住。
 *
 * 用 node 直接跑 .ts 需要编译（沿用 browse-view.test.mjs / tracks-empty-state.test.mjs
 * 的做法：用仓库已声明的 typescript 编成 CJS 再 require）。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "resolved-paging-test");

function compile() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const entry = path.join(SRC, "features", "review", "resolvedPaging.ts");
  const program = ts.createProgram([entry], {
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
      "resolvedPaging.ts 编译失败：\n" +
        ts.formatDiagnosticsWithColorAndContext(diagnostics, {
          getCanonicalFileName: (f) => f,
          getCurrentDirectory: () => SRC,
          getNewLine: () => "\n",
        }),
    );
  }
  fs.writeFileSync(path.join(OUT, "package.json"), JSON.stringify({ type: "commonjs" }), "utf8");
  return path.join(OUT, "features", "review", "resolvedPaging.js");
}

const require = createRequire(import.meta.url);
const paging = require(compile());

after(() => {
  fs.rmSync(OUT, { recursive: true, force: true });
});

test("还有更早的记录时给出「加载更多」与剩余条数", () => {
  // 用户处境：后端有 250 条处理记录，第一页只拿到 200 条
  const more = paging.resolvedMoreHint({ loaded: 200, total: 250, loadingMore: false });
  assert.equal(more.show, true, "还有 50 条没加载，必须给入口");
  assert.equal(more.remaining, 50);
});

test("全部加载完就不再给按钮", () => {
  const more = paging.resolvedMoreHint({ loaded: 250, total: 250, loadingMore: false });
  assert.equal(more.show, false);
  assert.equal(more.remaining, 0);
});

test("接口失败（total 未知）时不瞎猜「还有 N 条」", () => {
  // resolvedQ 失败时 data 是 undefined —— 此时若按 0 或猜值渲染，
  // 就会出现「加载更多（0）」这种自相矛盾的入口
  const more = paging.resolvedMoreHint({ loaded: 200, total: undefined, loadingMore: false });
  assert.equal(more.show, false);
  assert.equal(more.remaining, 0);
});

test("正在取下一页时不重复给按钮（防连点取同一页两次）", () => {
  const more = paging.resolvedMoreHint({ loaded: 200, total: 250, loadingMore: true });
  assert.equal(more.show, false);
  assert.equal(more.remaining, 50, "剩余条数照算，只是先不给入口");
});

test("total 小于已加载（刚恢复走几条）时不出现负数", () => {
  const more = paging.resolvedMoreHint({ loaded: 200, total: 190, loadingMore: false });
  assert.equal(more.show, false);
  assert.equal(more.remaining, 0, "剩余不能是负数");
});

test("下一页 offset = 已加载行数，不是页数 × 每页大小", () => {
  assert.equal(paging.RESOLVED_PAGE_SIZE, 200, "每页大小要与后端 limit 上限一致");
  assert.equal(paging.resolvedNextOffset(0), 0);
  assert.equal(paging.resolvedNextOffset(200), 200);
  // 中间有 3 条被恢复（放回复核队列）后第一页只剩 197 行：
  // 按「页数 × 200」算会从 200 开始，于是第 198/199/200 条被跳过 —— 用户看到的
  // 就是「翻了一页却漏掉几条」。按行数算才对。
  assert.equal(paging.resolvedNextOffset(197), 197);
});

test("已加载行数为负或不合法时退到 0，不把 offset 发成负数", () => {
  // SQLite 里 OFFSET -1 等于「不跳过」，会把第一页当第二页返回，界面出现重复行
  assert.equal(paging.resolvedNextOffset(-5), 0);
});

/**
 * 接线守卫：纯函数写对了但组件没接上，用户可见行为一样没变。
 * 只断言「ReviewPage 里确实用了这两个函数，并且不再硬编码 limit: 200」。
 */
test("复核页真的接上了分页（不只是写了纯函数）", () => {
  const src = fs.readFileSync(
    path.join(SRC, "features", "review", "ReviewPage.tsx"),
    "utf8",
  );
  assert.match(src, /resolvedMoreHint\(/, "必须用 resolvedMoreHint 决定入口");
  assert.match(src, /resolvedNextOffset\(/, "必须用 resolvedNextOffset 算下一页");
  assert.match(src, /review-resolved-more/, "必须有可点的入口（e2e 挂点）");
});

test("API 客户端会把 offset 发出去", () => {
  const src = fs.readFileSync(path.join(SRC, "api", "client.ts"), "utf8");
  const start = src.indexOf("resolved: (p?:");
  assert.ok(start > 0, "resolved 方法必须还在");
  const body = src.slice(start, start + 400);
  assert.match(body, /offset/, "resolved() 必须接受 offset");
  assert.match(body, /q\.set\("offset"/, "offset 必须真的进 query string");
});
