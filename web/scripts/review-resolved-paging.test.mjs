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
 * 这个文件钉住**分页口径**的纯判定。真实端到端行为（点了按钮之后最早那条真的
 * 出现在页面上）由 `e2e/specs/review-resolved.spec.ts` 的 `[OL-36:resolved-paging]`
 * 承担，Rust 侧由 `resolved_list_pages_past_the_200_row_window` 用真实 handler +
 * 真实 SQLite 承担。
 *
 * 注意（走过弯路的记录）：
 *  - 后端把 limit 夹在 1..200，所以**放大 limit 不成立**（400 会被夹成 200），
 *    必须真的发 offset；
 *  - offset 要用**已加载行数**而不是「页数 × 每页大小」，否则中间有记录被恢复后
 *    会跳过若干行。
 *
 * 用 node 直接跑 .ts 需要编译（沿用 browse-view.test.mjs / tracks-empty-state.test.mjs
 * 的做法：用仓库已声明的 typescript 编成 CJS 再 require）。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
// 目录名带 pid：同一 worktree 里并发跑两个 `npm test` 时互不删对方的产物
const OUT = path.join(WEB, ".tmp", `resolved-paging-test-${process.pid}`);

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

test("一页 200 条，且不超过后端 clamp 上限", () => {
  // 请求超过 200 会被后端静默夹回 200 —— 那就是「放了按钮却没反应」的成因
  assert.equal(paging.RESOLVED_PAGE_SIZE, 200);
  assert.equal(paging.RESOLVED_BACKEND_LIMIT_CAP, 200);
  assert.ok(
    paging.RESOLVED_PAGE_SIZE <= paging.RESOLVED_BACKEND_LIMIT_CAP,
    "每页大小不能大于后端会兑现的上限，否则列表永远不变长",
  );
});

test("下一页 offset = 已加载行数（不是页数 × 每页大小）", () => {
  assert.equal(paging.resolvedNextOffset(0), 0);
  assert.equal(paging.resolvedNextOffset(200), 200);
  assert.equal(paging.resolvedNextOffset(400), 400);
  // 中间恢复走 3 条后第一页只剩 197 行：按「页数×200」会从 200 开始，
  // 于是第 198/199/200 条被跳过 —— 用户看到「翻了一页却漏掉几条」
  assert.equal(paging.resolvedNextOffset(197), 197);
});

test("已加载行数非法时退到 0，不把 offset 发成负数", () => {
  // SQLite 里 OFFSET -1 等于「不跳过」，会把第一页当第二页返回，界面出现重复行
  assert.equal(paging.resolvedNextOffset(-5), 0);
  assert.equal(paging.resolvedNextOffset(Number.NaN), 0);
});

test("还有更早的记录时给出入口与剩余条数", () => {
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
  const more = paging.resolvedMoreHint({ loaded: 200, total: undefined, loadingMore: false });
  assert.equal(more.show, false);
  assert.equal(more.remaining, 0);
});

test("正在取下一页时不重复给入口（防连点取同一页两次）", () => {
  const more = paging.resolvedMoreHint({ loaded: 200, total: 250, loadingMore: true });
  assert.equal(more.show, false);
  assert.equal(more.remaining, 50, "剩余条数照算，只是先不给入口");
});

test("total 小于已加载（刚恢复走几条）时不出现负数", () => {
  const more = paging.resolvedMoreHint({ loaded: 200, total: 190, loadingMore: false });
  assert.equal(more.show, false);
  assert.equal(more.remaining, 0, "剩余不能是负数");
});

test("追加下一页：按 track_id 去重，先到的优先", () => {
  const first = [
    { track_id: 3, v: "a" },
    { track_id: 2, v: "a" },
  ];
  // 翻页期间有人处理了新记录插到最前 → 第二页与第一页重叠一行
  const second = [
    { track_id: 2, v: "b" },
    { track_id: 1, v: "b" },
  ];
  const merged = paging.appendResolvedPage(first, second);
  assert.deepEqual(
    merged.map((r) => r.track_id),
    [3, 2, 1],
    "重叠行只能出现一次，顺序保持",
  );
  assert.equal(merged[1].v, "a", "重叠时保留先出现的那份");
});

test("追加空页不改变已有内容", () => {
  const first = [{ track_id: 5 }];
  assert.deepEqual(paging.appendResolvedPage(first, []).map((r) => r.track_id), [5]);
  assert.deepEqual(paging.appendResolvedPage([], [{ track_id: 9 }]).map((r) => r.track_id), [9]);
});

test("翻完全部页：不重不漏", () => {
  // 模拟后端 450 条、每页 200 条：三页拼起来恰好是全量
  const all = Array.from({ length: 450 }, (_, i) => ({ track_id: 450 - i }));
  let loaded = [];
  let offset = 0;
  while (loaded.length < all.length) {
    const page = all.slice(offset, offset + paging.RESOLVED_PAGE_SIZE);
    loaded = paging.appendResolvedPage(loaded, page);
    const next = paging.resolvedNextOffset(loaded.length);
    if (next <= offset) break;
    offset = next;
  }
  assert.equal(loaded.length, 450, "必须取到全量");
  assert.equal(new Set(loaded.map((r) => r.track_id)).size, 450, "不能有重复");
  assert.equal(loaded[loaded.length - 1].track_id, 1, "最后取到的是最早那条");
});

test("临时编译目录带 pid，并发跑测试互不干扰", () => {
  // 曾经用固定目录 .tmp/resolved-paging-test，作者与验证者同时跑 npm test
  // 会互相删目录，表现为 ENOENT ... package.json
  assert.match(OUT, new RegExp(`-${process.pid}$`), `编译目录应带 pid：${OUT}`);
});

// ---------------------------------------------------------------------------
// #613 R2：跨会话时全量计数漂移 —— 「加载更多」提前消失、界面不提示还差几条
//
// 场景：用户 A 在「已处理」里翻页；翻到一半，用户 B 在另一个会话处理了 5 条。
// 这张表按 updated_at DESC 排且是活的 ⇒ 服务端的 total 变大 ⇒ **第一页那份
// total 过期（偏小）**。老口径拿它算 remaining = total - loaded ⇒ 提前算成 0 ⇒
// 「加载更多」按钮消失 ⇒ 用户再也翻不到最后那几条，界面上「450 / 450」看着像
// 已经全加载完了，一点提示都没有。
//
// 修法：每一页的响应都带着服务端**那一刻**的 total，用最新一次观察到的那份。
// ---------------------------------------------------------------------------

test("#613 R2：剩余条数按最新一页带回来的计数算，不用过期那份", () => {
  // 第一页拿到时服务端说一共 450 条
  const args = {
    loaded: 400,
    total: 450,
    // 翻到第二页：这期间另一个会话处理了 5 条 → 这一页带回来的 total 是 455
    latestTotal: 455,
    loadingMore: false,
  };
  const more = paging.resolvedMoreHint(args);
  assert.equal(more.total, 455, "计数要用最新一次响应带回来的那份");
  assert.equal(more.remaining, 55, "剩余条数按最新计数算，不按过期那份");
  assert.equal(more.show, true);
});

test("#613 R2：已加载到旧计数时，「加载更多」不会提前消失", () => {
  // 老口径：只认第一页那份 total ⇒ 已加载 450 / total 450 ⇒ remaining = 0 ⇒ 按钮没了，
  // 而服务端其实有 455 条 ⇒ 用户再也翻不到那 5 条，界面上也不提示。
  const stale = paging.resolvedMoreHint({
    loaded: 450,
    total: 450,
    loadingMore: false,
  });
  assert.equal(stale.show, false, "老口径：按钮提前消失（这正是要修的症状）");

  const fresh = paging.resolvedMoreHint({
    loaded: 450,
    total: 450,
    latestTotal: 455,
    loadingMore: false,
  });
  assert.equal(fresh.show, true, "还有 5 条就还得给入口");
  assert.equal(fresh.remaining, 5);
  assert.equal(fresh.total, 455, "计数也跟着更新，界面上看得出还差 5 条");
});

test("#613 R2：取不到新计数时退回旧的那份，两份都没有才是「不知道」", () => {
  const onlyOld = paging.resolvedMoreHint({
    loaded: 200,
    total: 450,
    latestTotal: undefined,
    loadingMore: false,
  });
  assert.equal(onlyOld.total, 450, "新的拿不到就用旧的那份，别把计数写没");
  assert.equal(onlyOld.remaining, 250);

  const neither = paging.resolvedMoreHint({
    loaded: 200,
    total: undefined,
    latestTotal: undefined,
    loadingMore: false,
  });
  assert.equal(neither.total, undefined, "不知道就写「—」，不瞎猜");
  assert.equal(neither.show, false);
  assert.equal(neither.remaining, 0);
});
