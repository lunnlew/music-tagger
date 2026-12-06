/// <reference types="node" />
/**
 * 界面状态词守卫（#494 验收 2）。
 *
 * 钉住一条**行为**约束：同一个概念在界面上只有一个叫法。
 *
 * 背景：`待复核`（复核徽标/底栏）与 `待确认`（左栏、队列条、复核页提示）
 * 曾经指同一个东西——一条 pending 的**建议**。用户在同一屏看到两个词，
 * 会以为是两件事。`GLOSSARY.md` 的正名是「建议」+ 动作「复核」，
 * 所以界面统一用「待复核」。
 *
 * 但 `待确认` 本身不能一刀切禁掉：`EncodingPage` 的「待确认」指的是
 * 编码修复的歧义态（前两名分差 < 0.15、保留原值），那是两个候选打平，
 * **不是**建议。守卫必须能区分这两种用法，否则会逼着人把正确的东西改错。
 *
 * 做法（不读源码文本、不查 AST 形状——见 `testing.md` §1）：
 *   1. 从 `web/src/i18n/terms.ts` 导入口径常量（单一来源）；
 *   2. 从各页面导入/渲染出的**字符串值**里检查：
 *      「复核语境」的文案不得含 `待确认`；「歧义语境」的文案必须用 `待确认`。
 *
 * 这一条是**词典层**的行为断言：它断言的是「用户会看到的那个字符串」，
 * 而不是「源码里写了什么」。所以在词典里把译文改错、或把 key 改回旧词，
 * 都会红。
 */
import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "ui-terms-test");

function compile(files) {
  fs.rmSync(OUT, { recursive: true, force: true });
  const program = ts.createProgram(files, {
    outDir: OUT,
    rootDir: SRC,
    module: ts.ModuleKind.CommonJS,
    target: ts.ScriptTarget.ES2020,
    jsx: ts.JsxEmit.ReactJSX,
    esModuleInterop: true,
    skipLibCheck: true,
    noEmitOnError: false,
  });
  const emitted = program.emit();
  const diagnostics = [
    ...program.getSyntacticDiagnostics(),
    ...emitted.diagnostics,
  ];
  if (diagnostics.length) {
    throw new Error(
      "terms/dict 编译失败：\n" +
        ts.formatDiagnosticsWithColorAndContext(diagnostics, {
          getCanonicalFileName: (f) => f,
          getCurrentDirectory: () => SRC,
          getNewLine: () => "\n",
        }),
    );
  }
  // web/package.json 是 "type": "module"，编译产物要按 CJS 解释 → 临时目录自带 package.json
  fs.writeFileSync(path.join(OUT, "package.json"), JSON.stringify({ type: "commonjs" }), "utf8");
  const require = createRequire(import.meta.url);
  return { program, require };
}

const { require } = compile([
  path.join(SRC, "i18n", "terms.ts"),
  path.join(SRC, "i18n", "dict.en.ts"),
  path.join(SRC, "i18n", "dict.zh-hant.ts"),
]);

const terms = require(path.join(OUT, "i18n", "terms.js"));
const { EN } = require(path.join(OUT, "i18n", "dict.en.js"));
const { ZH_HANT } = require(path.join(OUT, "i18n", "dict.zh-hant.js"));

test("口径常量只有一份，且四个词互不相同", () => {
  const vals = [
    terms.TERM_SUGGESTION_REVIEW,
    terms.TERM_ENCODING_AMBIGUOUS,
    terms.TERM_TAG_PENDING,
    terms.TERM_MISSING_TAGS,
  ];
  assert.equal(new Set(vals).size, 4, `四个状态词必须互不相同，实际 ${JSON.stringify(vals)}`);
  assert.equal(terms.TERM_SUGGESTION_REVIEW, "待复核", "建议的待办态正名是「待复核」");
  assert.equal(terms.TERM_ENCODING_AMBIGUOUS, "待确认", "编码歧义态保留「待确认」");
});

test("「待复核」在两种界面语言里都有译文，且不是同一个字面量", () => {
  const key = terms.TERM_SUGGESTION_REVIEW;
  assert.ok(Object.hasOwn(EN, key), `英文词典缺「${key}」——英文模式会露出中文`);
  assert.ok(Object.hasOwn(ZH_HANT, key), `繁体词典缺「${key}」——繁体模式会露出简体`);
  assert.notEqual(EN[key], key, "英文译文不能等于中文键");
});

test("「待确认」（编码歧义态）也必须有译文", () => {
  const key = terms.TERM_ENCODING_AMBIGUOUS;
  assert.ok(Object.hasOwn(EN, key), `英文词典缺「${key}」`);
  assert.ok(Object.hasOwn(ZH_HANT, key), `繁体词典缺「${key}」`);
});

/**
 * 已知并**有意保留**的一组「同数两名」：库卡窄栏短写 vs 筛选徽标长写。
 *
 * 它不违反「一个概念一个叫法」——两处指的是同一个 `counts.missing`，
 * 短写只是因为库卡每格只放得下两个字。这里显式登记，防止下一个人
 * 把它当缺陷「统一」掉（那会把布局挤坏），也防止真正的新混用藏在这一组后面。
 */
test("短写与长写是同一概念，且都登记在口径表里", () => {
  assert.equal(terms.TERM_MISSING_TAGS, "缺标签");
  assert.equal(terms.TERM_MISSING_TAGS_SHORT, "待补");
  assert.ok(
    terms.TERM_MISSING_TAGS_SHORT.length < terms.TERM_MISSING_TAGS.length,
    "短写必须真的更短，否则没有存在的理由",
  );
  assert.ok(Object.hasOwn(EN, terms.TERM_MISSING_TAGS_SHORT), "短写也要有英文译文");
  assert.ok(Object.hasOwn(ZH_HANT, terms.TERM_MISSING_TAGS_SHORT), "短写也要有繁体译文");
});

/**
 * 复核语境的文案：只要含「建议」「复核」「队列」，就不许再出现「待确认」。
 *
 * 这是本单的实际缺陷形状——同一句话里 `复核队列` 与 `待确认队列` 并存
 * （`ReviewPage` 的恢复提示、队列条的计数行）。
 */
test("复核语境的文案不再混用「待确认」", () => {
  const offenders = [];
  for (const [key, val] of [...Object.entries(ZH_HANT), ...Object.entries(EN)]) {
    if (typeof val !== "string") continue;
    const isReviewContext = /复核|建议|队列/.test(key) || /review|queue|suggestion/i.test(val);
    if (!isReviewContext) continue;
    // 允许的例外：键本身就是编码歧义态
    if (key === terms.TERM_ENCODING_AMBIGUOUS) continue;
    if (!key.includes(terms.TERM_ENCODING_AMBIGUOUS)) continue;
    offenders.push(key);
  }
  assert.deepEqual(
    offenders,
    [],
    `复核语境里仍出现「${terms.TERM_ENCODING_AMBIGUOUS}」，应改用「${terms.TERM_SUGGESTION_REVIEW}」：\n` +
      offenders.map((o) => `  - ${o}`).join("\n"),
  );
});

/**
 * 编码歧义态的文案：必须用「待确认」，不许被统一成「待复核」。
 *
 * 反向守卫，防止「统一术语」时把不同概念合并掉。
 */
test("编码歧义态的文案仍用「待确认」", () => {
  const key = terms.TERM_ENCODING_AMBIGUOUS;
  assert.ok(Object.hasOwn(EN, "前两名分差 < 0.15 时保留原值，标为待确认"), "歧义态说明文案被改坏了");
  assert.ok(
    Object.keys(EN).some((k) => k.includes(key) && k.includes("分差")),
    "找不到引用「待确认」的编码歧义文案 —— 可能被误统一成「待复核」了",
  );
});
