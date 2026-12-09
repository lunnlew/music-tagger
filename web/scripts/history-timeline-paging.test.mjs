import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #939：历史页的全库时间线以前只请求一次 200 条（后端 `MAX_LIMIT`），再早的写入在界面上
 * 没有任何出口 —— 底部那句「只显示最近 200 条」说了实话，却没给下一步。
 *
 * 这条钉住分页的两半里**能离线断言的那半**（纯判定）：
 *   ① 还有没有下一页（`loaded === total` 时不该再给按钮）；
 *   ② offset 怎么前进（按已加载行数，不是「页数 × 每页大小」）；
 *   ③ 追加时怎么去重（翻页期间发生新写入 ⇒ 第二页与第一页重叠）。
 *
 * 组件那半（`HistoryPage` 真的把 `offset` 发出去）由人工/E2E 覆盖：这里与
 * `gaps-list-paging.test.mjs` 同一套做法，`.ts` 用仓库已声明的 typescript 编成 CJS 再 require。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "history-timeline-paging-test");

function compile() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const program = ts.createProgram([path.join(SRC, "features", "history", "timelinePaging.ts")], {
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
  // web/package.json 是 "type": "module"，编译产物要按 CJS 解释 → 临时目录自带 package.json
  fs.writeFileSync(path.join(OUT, "package.json"), JSON.stringify({ type: "commonjs" }), "utf8");
  const req = createRequire(import.meta.url);
  return req(path.join(OUT, "features", "history", "timelinePaging.js"));
}

const paging = compile();

after(() => {
  fs.rmSync(OUT, { recursive: true, force: true });
});

test("还有多少条没取回来：按全库总数算，不看已加载条数", () => {
  assert.deepEqual(paging.historyMoreHint({ loaded: 200, total: 5832, loadingMore: false }), {
    show: true,
    remaining: 5632,
  });
  // 恰好取完 ⇒ 按钮消失（不能留一句「还有 0 条」）
  assert.deepEqual(paging.historyMoreHint({ loaded: 5832, total: 5832, loadingMore: false }), {
    show: false,
    remaining: 0,
  });
  // total 比已加载还小（翻页期间有版本被清理）：不显示负数
  assert.deepEqual(paging.historyMoreHint({ loaded: 400, total: 380, loadingMore: false }), {
    show: false,
    remaining: 0,
  });
  // 第一页还没回来时接口没有 total ⇒ 不瞎猜
  assert.deepEqual(paging.historyMoreHint({ loaded: 0, total: undefined, loadingMore: false }), {
    show: false,
    remaining: 0,
  });
  // 每页一页都取完的库（总数 <= 一页）不该出现「加载更多」
  assert.deepEqual(paging.historyMoreHint({ loaded: 198, total: 198, loadingMore: false }), {
    show: false,
    remaining: 0,
  });
  // 正在取下一页时不重复给按钮（否则连点会用同一个 offset 请求两次）
  assert.equal(paging.historyMoreHint({ loaded: 200, total: 5832, loadingMore: true }).show, false);
});

test("offset 按已加载行数前进，不是按页数 × 200", () => {
  assert.equal(paging.historyNextOffset(0), 0);
  assert.equal(paging.historyNextOffset(200), 200);
  assert.equal(paging.historyNextOffset(400), 400);
  // 上一页被删掉两条（版本行随曲目删除而消失）⇒ 按行数算才不会跳过记录
  assert.equal(paging.historyNextOffset(198), 198);
  assert.equal(paging.historyNextOffset(-5), 0);
  assert.equal(paging.historyNextOffset(Number.NaN), 0);
  assert.equal(paging.historyNextOffset(Number.POSITIVE_INFINITY), 0);
});

test("追加按版本 id 去重：翻页期间有新写入 ⇒ 第二页与第一页重叠，不能显示重复行", () => {
  const first = [
    { version_id: 30, created_at: 3 },
    { version_id: 29, created_at: 2 },
  ];
  const second = [
    { version_id: 29, created_at: 2 },
    { version_id: 28, created_at: 1 },
  ];
  assert.deepEqual(paging.appendTimelinePage(first, second), [
    { version_id: 30, created_at: 3 },
    { version_id: 29, created_at: 2 },
    { version_id: 28, created_at: 1 },
  ]);
  // 去重键只看 version_id：保留先出现的那份（第一页离「现在」更近）
  assert.deepEqual(paging.timelineRowKey({ version_id: 12 }), "v:12");
});

test("追加不改变顺序：翻转按创建顺序拼接，再按 id 倒序不该被重排", () => {
  const page = (ids) => ids.map((id) => ({ version_id: id }));
  const out = paging.appendTimelinePage(page([9, 8]), page([7, 6]));
  assert.deepEqual(
    out.map((r) => r.version_id),
    [9, 8, 7, 6],
  );
  // 空页不破坏已有内容
  assert.deepEqual(
    paging.appendTimelinePage(page([9, 8]), []).map((r) => r.version_id),
    [9, 8],
  );
});
