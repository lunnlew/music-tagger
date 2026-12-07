import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #661 R1 / R2 的行为守卫。
 *
 * R1：写盘确认弹窗与批量动作预览**必须显示字段标签**（标题/专辑/曲序…），
 *     不能把内部 key（`title:` / `album:`）摆给用户看。
 * R2：复核卡只画前 N 条 diff 时，必须说出「另有 N 个字段」。
 *
 * 两个被测对象都是**纯函数**（`web/src/features/library/writePreview.ts`、
 * `web/src/features/review/reviewFieldDiff.ts`），所以 node 能直接跑；
 * 界面接线（BatchBar 调 `changeLines`、ReviewPage 调 `splitFieldDiffs`）由
 * e2e 的 `[OL-16:write-preview-labels]` / `[OL-16:review-more-fields]` 钉，
 * 两边不互相替代。
 *
 * .ts 不能直接 import（"type": "module" 下 node 只认 .js），沿用
 * write-confirm.test.mjs 的做法：typescript 编译成 CJS 再 require。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "write-preview-label-test");

const ROOTS = [
  path.join(SRC, "features", "library", "fieldLabels.ts"),
  path.join(SRC, "features", "library", "writePreview.ts"),
  path.join(SRC, "features", "review", "reviewFieldDiff.ts"),
];

function compile() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const program = ts.createProgram(ROOTS, {
    outDir: OUT,
    rootDir: SRC,
    module: ts.ModuleKind.CommonJS,
    target: ts.ScriptTarget.ES2022,
    esModuleInterop: true,
    skipLibCheck: true,
    noEmitOnError: false,
    strict: true,
    noUnusedLocals: true,
    noUnusedParameters: true,
    noFallthroughCasesInSwitch: true,
    isolatedModules: true,
    moduleResolution: ts.ModuleResolutionKind.Node10,
  });
  const emitted = program.emit();
  const diagnostics = [
    ...program.getSyntacticDiagnostics(),
    ...program.getSemanticDiagnostics(),
    ...emitted.diagnostics,
  ];
  if (diagnostics.length) {
    throw new Error(
      "被测模块编译失败：\n" +
        ts.formatDiagnosticsWithColorAndContext(diagnostics, {
          getCanonicalFileName: (f) => f,
          getCurrentDirectory: () => SRC,
          getNewLine: () => "\n",
        }),
    );
  }
  fs.writeFileSync(path.join(OUT, "package.json"), JSON.stringify({ type: "commonjs" }), "utf8");
}

compile();
const require = createRequire(import.meta.url);
const { FIELD_LABEL } = require(path.join(OUT, "features", "library", "fieldLabels.js"));
const preview = require(path.join(OUT, "features", "library", "writePreview.js"));
const { splitFieldDiffs, SHOWN_FIELD_DIFFS } = require(
  path.join(OUT, "features", "review", "reviewFieldDiff.js"),
);

after(() => {
  fs.rmSync(OUT, { recursive: true, force: true });
});

/** 界面里的 `t`：中文源串原样返回（测试只关心「是不是标签」）。 */
const identity = (s) => s;

/** 反例探针：每次调用都记录，且把不确定的串标出来。 */
function tracer() {
  const seen = [];
  const t = (s) => {
    seen.push(s);
    return s;
  };
  return { t, seen };
}

// --- R1：写盘预览显示字段标签，不显示内部 key ------------------------------

test("changeLine 用字段标签渲染，不出现内部 key（R1）", () => {
  const line = preview.changeLine({ field: "title", from: "旧标题", to: "新标题" }, identity);
  assert.equal(line, "标题: 旧标题 → 新标题");
  assert.ok(!line.includes("title"), `不应该出现裸 key：${line}`);
});

test("changeLine 覆盖写盘会碰到的每个字段（标题/艺术家/专辑/曲序/碟号/流派）", () => {
  for (const field of ["title", "artist", "album", "track_no", "disc_no", "genre"]) {
    const line = preview.changeLine({ field, from: "a", to: "b" }, identity);
    const label = FIELD_LABEL[field];
    assert.ok(label, `${field} 应该在共享标签表里`);
    assert.ok(
      line.startsWith(`${label}:`),
      `${field} 渲染成了「${line}」，应以「${label}:」开头——用户不该看到内部 key`,
    );
    assert.ok(!line.startsWith(`${field}:`), `${field} 仍在渲染内部 key`);
  }
});

test("未知字段退回 key 本身：不吞掉「改了哪个字段」这条信息", () => {
  const line = preview.changeLine({ field: "mood", from: "开心", to: "安静" }, identity);
  assert.equal(line, "mood: 开心 → 安静");
});

test("from/to 缺失时用占位符 —，不会渲染成 undefined", () => {
  const line = preview.changeLine({ field: "album", from: null, to: "新专辑" }, identity);
  assert.equal(line, "专辑: — → 新专辑");
  assert.ok(!line.includes("undefined") && !line.includes("null"));
});

test("changeLines 保持顺序与条数（弹窗先看前几首的顺序即用户看到的顺序）", () => {
  const changes = [
    { field: "title", from: "a", to: "b" },
    { field: "album", from: null, to: "c" },
  ];
  const lines = preview.changeLines(changes, identity);
  assert.deepEqual(lines, ["标题: a → b", "专辑: — → c"]);
});

test("翻译函数真的被用上（不是硬编码中文）", () => {
  const { t, seen } = tracer();
  preview.changeLine({ field: "artist", from: "x", to: "y" }, t);
  assert.deepEqual(seen, ["艺术家"], "标签必须经过 t()，否则英文/繁体界面会露中文");
});

// --- 共享标签表：一处定义，覆盖原先 5 份抄写的并集 -------------------------

test("共享标签表覆盖原先 5 份抄写的并集（TrackPage 的扩展字段也在）", () => {
  const union = [
    "title",
    "artist",
    "album",
    "album_artist",
    "year",
    "track_no",
    "disc_no",
    "genre",
    "composer",
    "lyrics",
    "comment",
  ];
  for (const field of union) {
    assert.ok(FIELD_LABEL[field], `共享表缺 ${field}——抄写合并时漏了字段`);
  }
});

// --- R2：复核卡「另有 N 个字段」 -------------------------------------------

test("splitFieldDiffs：3 个字段 → 显示 2 条、另有 1 条（R2）", () => {
  const { shown, hidden } = splitFieldDiffs([
    { field: "title" },
    { field: "album" },
    { field: "year" },
  ]);
  assert.equal(shown.length, 2);
  assert.equal(hidden, 1, "3 个字段的提案必须提示「另有 1 个」");
});

test("splitFieldDiffs：恰好 2 条 / 0 条时不提示", () => {
  assert.equal(splitFieldDiffs([{ field: "title" }, { field: "album" }]).hidden, 0);
  assert.equal(splitFieldDiffs([]).hidden, 0);
});

test("splitFieldDiffs：N 取 changes.length - 显示条数，不是写死的 1", () => {
  const five = ["title", "artist", "album", "year", "genre"].map((field) => ({ field }));
  assert.equal(splitFieldDiffs(five).hidden, five.length - SHOWN_FIELD_DIFFS);
  assert.equal(splitFieldDiffs(five).hidden, 3);
});

test("显示的条数就是 SHOWN_FIELD_DIFFS（改成 1 时这条会红）", () => {
  const changes = [{ field: "title" }, { field: "album" }, { field: "year" }];
  assert.deepEqual(
    splitFieldDiffs(changes).shown.map((c) => c.field),
    ["title", "album"],
    "卡片固定画前 2 条；改口径要同时改这里",
  );
});
