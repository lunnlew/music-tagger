import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { zhconv } from "zhconv";

import {
  collectTranslateKeys,
  isTraditional,
  parseDictionary,
  zhHantOffenses,
} from "./lib/i18n-coverage.mjs";

/**
 * 繁体覆盖守卫（#610）的行为测试。
 *
 * 它守的是「界面切到『繁體中文』后不该出现简体」这件事，分两层：
 *   1. 判定逻辑本身：缺条 / 简体字形 / 繁体写法 三档各一条断言；
 *   2. 仓库现状：真词典 + 真源码扫一遍，缺口必须为 0——这条在基线上必红
 *      （基线缺 578 条），所以它是「守卫真的能拦住」的证据，而不是恒真。
 *
 * 为什么不直接把 `check-i18n.mjs` 跑一遍断言 exit 0：那只是在测脚本本身能跑，
 * 缺条时脚本的报错文案、退出码都属于实现细节；这里断言的是**判定结果**。
 */

const HERE = path.dirname(fileURLToPath(import.meta.url));
const SRC = path.join(HERE, "..", "src");
const toHant = (text) => zhconv(text, "zh-Hant");

// ---------- 1. 判定逻辑 ----------

test("缺条的键会被判为缺口", () => {
  const used = new Map([["目标已存在", "OrganizePage.tsx"]]);
  const dict = new Map();
  const { missing, notTraditional } = zhHantOffenses(used, dict, toHant);
  assert.deepEqual(missing, [["目标已存在", "OrganizePage.tsx"]]);
  assert.deepEqual(notTraditional, []);
});

test("有繁体译文时不算缺口", () => {
  const used = new Map([["目标已存在", "OrganizePage.tsx"]]);
  const dict = new Map([["目标已存在", "目標已存在"]]);
  const { missing, notTraditional } = zhHantOffenses(used, dict, toHant);
  assert.deepEqual(missing, []);
  assert.deepEqual(notTraditional, []);
});

test("有译文但译文仍是简体时算缺口", () => {
  const used = new Map([["目标已存在", "OrganizePage.tsx"]]);
  // 词典值没转：繁体界面会直接显示简体（正是 #610 的现象）
  const dict = new Map([["目标已存在", "目标已存在"]]);
  const { missing, notTraditional } = zhHantOffenses(used, dict, toHant);
  assert.deepEqual(missing, []);
  assert.deepEqual(notTraditional, [["目标已存在", "目标已存在"]]);
});

test("繁体判定是定点：繁体过、简体不过", () => {
  assert.equal(isTraditional("這一頁出了點問題", toHant), true);
  assert.equal(isTraditional("这一页出了点问题", toHant), false);
  // 简繁同形的键本来就不需要转，不能误判成缺口
  assert.equal(isTraditional("版本", toHant), true);
  assert.equal(isTraditional("ISRC", toHant), true);
});

test("解析词典时，对象字面量与 Object.assign 追加块都要读到", () => {
  const src = [
    "export const ZH_HANT: Record<string, string> = {",
    '  "新增": "新增",',
    '  "多行键":',
    '    "多行值",',
    "};",
    "Object.assign(ZH_HANT, {",
    '  "后补": "後補",',
    "});",
  ].join("\n");
  const dict = parseDictionary(src);
  assert.equal(dict.get("新增"), "新增");
  assert.equal(dict.get("多行键"), "多行值");
  assert.equal(dict.get("后补"), "後補");
});

test("扫 t() 键时只认字符串字面量，且保留转义原样", () => {
  const used = collectTranslateKeys([
    { path: "A.tsx", text: 'const a = t("目标已存在"); const b = t(变量); const c = t(`模板`);' },
    { path: "B.tsx", text: 'const d = t("带\\n换行的键");' },
  ]);
  assert.deepEqual([...used.keys()], ["目标已存在", "带\\n换行的键"]);
  assert.equal(used.get("目标已存在"), "A.tsx");
});

// ---------- 2. 仓库现状（基线必红） ----------

test("繁体词典覆盖源码里全部 t() 键，且译文都是繁体", () => {
  const sources = [];
  (function walk(dir) {
    for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
      const p = path.join(dir, e.name);
      if (e.isDirectory()) walk(p);
      else if (/\.tsx?$/.test(e.name) && !p.includes(path.join("i18n", "dict."))) {
        sources.push({ path: path.relative(SRC, p).replace(/\\/g, "/"), text: fs.readFileSync(p, "utf8") });
      }
    }
  })(SRC);

  const used = collectTranslateKeys(sources);
  const dict = parseDictionary(fs.readFileSync(path.join(SRC, "i18n", "dict.zh-hant.ts"), "utf8"));
  const { missing, notTraditional } = zhHantOffenses(used, dict, toHant);

  assert.deepEqual(
    missing.map(([k, file]) => `${file}: ${k}`),
    [],
    `繁体词典缺 ${missing.length} 条（繁体界面会显示简体原文）`,
  );
  assert.deepEqual(
    notTraditional.map(([k, v]) => `${k} → ${v}`),
    [],
    `繁体译文里还有简体字形 ${notTraditional.length} 条`,
  );
});
