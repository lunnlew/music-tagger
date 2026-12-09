import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import ts from "typescript";

/**
 * #967：匹配页的候选打分构成表同时是**选择器**。
 *
 * 现场：表格列着全部候选的七维构成，但一行都点不了；要换候选必须回头去点左栏
 * 列表或右上 pill。于是「看得见全部分数」和「能选其中一个」是两件事。
 *
 * 这里断言的是**渲染出来的东西**（不是源码文本）：
 * - 传了 `onPick` ⇒ 每行有一个可聚焦的 `aria-pressed` 按钮，选中行的
 *   `aria-pressed` 是 true，其它行 false；
 * - 不传 `onPick` ⇒ 表格只读（没有选择按钮，也没有「可点」标记）；
 * - `activeIndex = -1`（后端判分数接近、用户还没选）⇒ 一行都不选中。
 *
 * 与 `settings-precision.test.mjs` 同一套做法：`.tsx` 用仓库已声明的
 * typescript 编成 CJS 再 require，然后 `renderToStaticMarkup` 断言 DOM 输出。
 * 组件只 import `react` 与纯类型，文案函数 `t` 由调用方传入，所以 node 里
 * 不需要浏览器 i18n 环境（base 版组件直接 import i18n，故这里补一个
 * localStorage 桩，让父提交也能真的渲染出来——父红必须是断言差异，
 * 不是「加载不到模块」那种弱证据）。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "match-score-select-test");

function compile() {
  fs.rmSync(OUT, { recursive: true, force: true });
  // 只给入口：入口 import 的文件（base 版还有 i18n 字典）会被 program 自动带上并一起 emit。
  const entry = path.join(SRC, "features", "match", "ScoreBreakdownTable.tsx");
  const program = ts.createProgram([entry], {
    outDir: OUT,
    rootDir: SRC,
    module: ts.ModuleKind.CommonJS,
    moduleResolution: ts.ModuleResolutionKind.Node10,
    target: ts.ScriptTarget.ES2022,
    jsx: ts.JsxEmit.ReactJSX,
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
  return req(path.join(OUT, "features", "match", "ScoreBreakdownTable.js"));
}

const table = compile();

after(() => {
  fs.rmSync(OUT, { recursive: true, force: true });
});

// i18n 的 getLang() 读 localStorage；base 版组件渲染时会走到那里。
globalThis.localStorage = globalThis.localStorage ?? { getItem: () => null, setItem() {} };

/** identity t + `{n}` 插值：中文是源语言，断言看到的 key 就是渲染文案。 */
const t = (key, vars) => {
  let out = key;
  if (vars) for (const [k, v] of Object.entries(vars)) out = out.split(`{${k}}`).join(String(v));
  return out;
};

const DIMS = [
  ["title", "标题", 0.32],
  ["artist", "艺术家", 0.18],
  ["album", "专辑", 0.14],
  ["duration", "时长", 0.16],
  ["track", "曲序", 0.1],
  ["trust", "源可信度", 0.06],
  ["year", "年份", 0.04],
];

const cand = (i, over = {}) => ({
  source: "musicbrainz",
  release_id: `rel-${i}`,
  title: `候选 ${i}`,
  artist: "某艺术家",
  score: 0.9 - i * 0.1,
  ...over,
  score_breakdown: {
    dimensions: DIMS.map(([field, label, weight]) => ({
      field,
      label,
      score: 0.8,
      weight,
      contribution: 0.8 * weight,
      known: true,
      evidence: [],
    })),
  },
});

const render = (props) => renderToStaticMarkup(createElement(table.ScoreBreakdownTable, { t, ...props }));

test("传了 onPick：每行一个选择按钮，选中行的 aria-pressed 是 true，其它行 false", () => {
  const html = render({ candidates: [cand(0), cand(1), cand(2)], activeIndex: 1, onPick: () => {} });
  const pressed = [...html.matchAll(/<button[^>]*>/g)]
    .map((m) => m[0])
    .map((tag) => {
      const id = tag.match(/data-testid="match-score-pick-(\d+)"/);
      if (!id) return null;
      const state = tag.match(/aria-pressed="(true|false)"/);
      return [id[1], state?.[1] ?? "missing"];
    })
    .filter(Boolean);
  assert.deepEqual(
    pressed,
    [
      ["0", "false"],
      ["1", "true"],
      ["2", "false"],
    ],
    "只有当前选中下标的按钮是按下态",
  );
  assert.match(html, /data-testid="match-score-row-1"[^>]*data-active="true"/, "选中的行有可定位的选中态");
  assert.match(html, /data-testid="match-score-row-1"[^>]*sb-row-on/, "选中行带高亮 class");
  assert.doesNotMatch(html, /data-testid="match-score-row-0"[^>]*data-active/, "未选中的行不标选中");
  assert.match(html, /<table[^>]*data-selectable="true"/, "可选择的表格带标记（CSS 据此给整行手型）");
});

test("activeIndex = -1（后端判分数接近、用户还没选）：三行都不选中，选择按钮都在", () => {
  const html = render({ candidates: [cand(0), cand(1), cand(2)], activeIndex: -1, onPick: () => {} });
  assert.equal((html.match(/aria-pressed="true"/g) ?? []).length, 0, "没有任何一行被默认选中");
  assert.equal((html.match(/data-testid="match-score-pick-/g) ?? []).length, 3, "三行都可选");
  assert.doesNotMatch(html, /data-active="true"/, "行上没有选中标记");
});

test("不传 onPick：表格只读——没有选择按钮，也没有「可点」标记", () => {
  const html = render({ candidates: [cand(0), cand(1)], activeIndex: 1 });
  assert.doesNotMatch(html, /match-score-pick-/, "只读表格不该出现选择按钮");
  assert.doesNotMatch(html, /data-selectable/, "只读表格不标成可点");
  assert.match(html, /候选 0/, "候选名照常显示");
  assert.match(html, /候选 1/);
});

test("没有候选：说明「暂无候选」，不渲染只有表头的空表", () => {
  const html = render({ candidates: [], activeIndex: -1, onPick: () => {} });
  assert.match(html, /暂无候选，无法比较打分构成/);
  assert.doesNotMatch(html, /<table/, "空表头会让人以为「有表没数据」，这里不渲染");
});
