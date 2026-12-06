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
 * 残余单把它记成「客户端硬编码 limit:200，后端本来就支持 limit，加个加载更多即可」。
 * 核代码后两处都不准：后端把 limit 夹到 1..200 **且没有 offset**，所以「翻不动」是
 * 接口层面的；而补上 offset 之后，这里还踩到第二个坑——`/api/scrape/resolved`
 * 按 `updated_at DESC` 排序，表是活的（恢复一条、接受一条都会移动游标），
 * 用 offset 追加就会漏行或重复。
 *
 * 所以最终的形状是：
 *   后端：补 `offset`（通用能力，由 Rust 侧真实 handler + 真实 SQLite 用例钉住）；
 *   前端：窗口从 200 逐步放大（每次重取最新 N 条，没有游标可错位）。
 * 这个文件钉住前端那一半的判定。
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
  // 用户处境：后端有 250 条处理记录，第一窗只拿到 200 条
  const more = paging.resolvedMoreHint({
    loaded: 200,
    total: 250,
    loadingMore: false,
    limit: 200,
  });
  assert.equal(more.show, true, "还有 50 条没加载，必须给入口");
  assert.equal(more.remaining, 50);
});

test("全部加载完就不再给按钮", () => {
  const more = paging.resolvedMoreHint({
    loaded: 250,
    total: 250,
    loadingMore: false,
    limit: 400,
  });
  assert.equal(more.show, false);
  assert.equal(more.remaining, 0);
});

test("接口失败（total 未知）时不瞎猜「还有 N 条」", () => {
  // resolvedQ 失败时 data 是 undefined —— 此时若按 0 或猜值渲染，
  // 就会出现「加载更多（0）」这种自相矛盾的入口
  const more = paging.resolvedMoreHint({
    loaded: 200,
    total: undefined,
    loadingMore: false,
    limit: 200,
  });
  assert.equal(more.show, false);
  assert.equal(more.remaining, 0);
});

test("正在取下一批时不重复给按钮（防连点取两次）", () => {
  const more = paging.resolvedMoreHint({
    loaded: 200,
    total: 250,
    loadingMore: true,
    limit: 200,
  });
  assert.equal(more.show, false);
  assert.equal(more.remaining, 50, "剩余条数照算，只是先不给入口");
});

test("total 小于已加载（刚恢复走几条）时不出现负数", () => {
  const more = paging.resolvedMoreHint({
    loaded: 200,
    total: 190,
    loadingMore: false,
    limit: 200,
  });
  assert.equal(more.show, false);
  assert.equal(more.remaining, 0, "剩余不能是负数");
});

test("窗口撞到上限后不再给入口（点了也不会多）", () => {
  const more = paging.resolvedMoreHint({
    loaded: paging.RESOLVED_MAX_LIMIT,
    total: paging.RESOLVED_MAX_LIMIT + 500,
    loadingMore: false,
    limit: paging.RESOLVED_MAX_LIMIT,
  });
  assert.equal(more.show, false, "到顶了就不该给一个点了没反应的按钮");
});

test("窗口单调放大，每次加一页", () => {
  assert.equal(paging.RESOLVED_PAGE_SIZE, 200, "每页大小要与后端 limit 上限一致");
  assert.equal(paging.nextResolvedLimit(200), 400);
  assert.equal(paging.nextResolvedLimit(400), 600);
});

test("窗口永不缩小 —— 否则刚翻到的旧记录会突然消失", () => {
  // 刷新/恢复若把窗口打回 200，用户刚看到的第 300 条就会从界面上消失，
  // 比「翻不动」更糟（状态被悄悄改掉）
  for (const n of [200, 400, 1000, 3000]) {
    assert.ok(
      paging.nextResolvedLimit(n) >= n,
      `窗口只能放大或持平，实际 ${n} → ${paging.nextResolvedLimit(n)}`,
    );
  }
});

test("窗口封顶在最大值，不会无限增长", () => {
  let n = paging.RESOLVED_PAGE_SIZE;
  for (let i = 0; i < 100; i += 1) n = paging.nextResolvedLimit(n);
  assert.equal(n, paging.RESOLVED_MAX_LIMIT, "连点 100 次也必须停在封顶值");
});

test("非法窗口退到一页，不把 limit 发成 0 或负数", () => {
  // 后端把 limit 夹到 1..200：发 0 会变成「只取 1 条」，界面看起来像数据丢了
  assert.equal(paging.nextResolvedLimit(0), paging.RESOLVED_PAGE_SIZE);
  assert.equal(paging.nextResolvedLimit(-5), paging.RESOLVED_PAGE_SIZE);
});

/**
 * 接线守卫：纯函数写对了但组件没接上，用户可见行为一样没变。
 * 断言的是「调用了分页函数、真有可点的入口」，不断言代码长成某个形状。
 */
test("复核页真的接上了分页（不只是写了纯函数）", () => {
  const src = fs.readFileSync(path.join(SRC, "features", "review", "ReviewPage.tsx"), "utf8");
  assert.match(src, /resolvedMoreHint\(/, "必须用 resolvedMoreHint 决定入口");
  assert.match(src, /nextResolvedLimit\(/, "必须用 nextResolvedLimit 放大窗口");
  assert.match(src, /review-resolved-more/, "必须有可点的入口（e2e 挂点）");
  // 回归：曾经硬编码 `resolved({ limit: 200 })`，那正是「更早的记录看不到」的成因
  assert.ok(
    !/scrapeApi\.resolved\(\{\s*limit:\s*200\s*\}\)/.test(src),
    "不能再硬编码 limit: 200 —— 那是本单的病根",
  );
});

test("API 客户端会把 offset 发出去（后端通用能力，本页暂不依赖）", () => {
  const src = fs.readFileSync(path.join(SRC, "api", "client.ts"), "utf8");
  const start = src.indexOf("resolved: (p?:");
  assert.ok(start > 0, "resolved 方法必须还在");
  const body = src.slice(start, start + 400);
  assert.match(body, /offset/, "resolved() 必须接受 offset");
  assert.match(body, /q\.set\("offset"/, "offset 必须真的进 query string");
});
