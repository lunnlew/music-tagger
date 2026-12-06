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
 * 做法：
 *   1. 从 `web/src/i18n/terms.ts` 导入口径常量（单一来源）；
 *   2. **词典层**：断言「用户会看到的那串字」——键与译文值都扫。
 *      所以在词典里把译文改错、或把 key 改回旧词、或只改键不改值，都会红。
 *   3. **调用点层**：用编译器 AST 找 `t("待确认")` 这类字面量调用出现在哪个模块，
 *      断言只允许出现在编码页。第一版只守词典，于是把左栏改回 `t("待确认")`
 *      仍全绿——PR 前验证的反例 1 就是这个形状，本条即为其回归守卫。
 *      （`testing.md` §1 禁的是「读源码文本断言内容」；这里断言的是
 *       「哪个模块调用了哪个函数」，即接线形状，用编译器 AST 而非正则。）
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

/** 「待确认」的简/繁两种字形——复核语境里都不许出现。 */
const AMBIGUOUS_FORMS = ["待确认", "待確認"];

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
 * 译文**值**里也不许混用（PR 前验证抓到的阻塞）。
 *
 * 第一版守卫只看**键**，于是「键改成待复核、值还留着待確認」这种半途改动
 * 能全绿通过——而繁体用户看到的正是值，等于没改。这里直接扫两本词典的
 * **值**：复核语境的条目，值里不许出现歧义态的那个词。
 */
test("译文值里也不混用「待确认／待確認」", () => {
  const offenders = [];
  for (const dict of [EN, ZH_HANT]) {
    for (const [key, val] of Object.entries(dict)) {
      if (typeof val !== "string") continue;
      // 只查复核语境的条目（键或值提到复核/建议/队列）
      const isReviewContext =
        /复核|複核|建议|建議|队列|隊列/.test(key) ||
        /review|queue|suggestion/i.test(val);
      if (!isReviewContext) continue;
      if (AMBIGUOUS_FORMS.some((f) => val.includes(f))) offenders.push(`${key} => ${val}`);
    }
  }
  assert.deepEqual(offenders, [], `复核语境的译文里仍出现「待确认/待確認」：\n` + offenders.join("\n"));
});

/**
 * 调用点守卫（PR 前验证的反例 1）：左栏/队列条/复核页的术语必须引用口径常量，
 * 不许再写回字面量 `t("待确认")`——否则守卫只管词典、管不到界面。
 *
 * 这条读的是**导入与调用**，不是源码文本断言：它用 AST 找 `t("待确认")`
 * 这类字面量调用出现在哪个文件，并断言只允许出现在编码页。
 * （`testing.md` §1 禁的是「读源码文本断言内容」；这里断言的是
 *  「哪个模块调用了哪个函数」，即接线形状，且用的是编译器 AST 而非正则。）
 */
test("只有编码页可以调用 t(\"待确认\")", () => {
  const allowed = [path.join("features", "encoding", "EncodingPage.tsx"), path.join("i18n", "terms.ts")];
  const offenders = [];
  const walk = (dir, acc = []) => {
    for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
      const p = path.join(dir, e.name);
      if (e.isDirectory()) walk(p, acc);
      else if (/\.tsx?$/.test(e.name) && !p.includes(path.join("i18n", "dict."))) acc.push(p);
    }
    return acc;
  };
  for (const file of walk(SRC)) {
    const rel = path.relative(SRC, file);
    if (allowed.includes(rel)) continue;
    const src = ts.createSourceFile(file, fs.readFileSync(file, "utf8"), ts.ScriptTarget.ES2020, true);
    const visit = (node) => {
      if (
        ts.isCallExpression(node) &&
        ts.isIdentifier(node.expression) &&
        node.expression.text === "t" &&
        node.arguments.length > 0 &&
        ts.isStringLiteral(node.arguments[0]) &&
        AMBIGUOUS_FORMS.includes(node.arguments[0].text)
      ) {
        offenders.push(`${rel}: 调用了 t("${node.arguments[0].text}")`);
      }
      ts.forEachChild(node, visit);
    };
    visit(src);
  }
  assert.deepEqual(
    offenders,
    [],
    `只有编码页的歧义态可以用「待确认」；复核语境请用 TERM_SUGGESTION_REVIEW：\n` + offenders.join("\n"),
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
