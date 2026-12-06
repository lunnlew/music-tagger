#!/usr/bin/env node
/**
 * i18n 守卫（界面重设计 V1 · S7）
 *
 * 三条规则：
 *
 * 1. **英文词典必须齐全**：源码里 t("中文") 的每个 key 都必须存在于
 *    dict.en.ts。缺一条 → 英文模式下那一处会露出中文（既不是中文界面，
 *    也不是完整英文界面 —— 这是最糟的结果）。
 *    这条是硬失败。
 *
 * 2. **硬编码中文棘轮**：源码里没走 t() 的中文文案只许减少不许增加。
 *    存量记在 i18n-baseline.json 里（按文件计数）；新增 = 失败，
 *    减少 = 通过并提示进度。
 *    这条是软失败（棘轮），因为存量有 1900 多处，一次清不完。
 *
 * 3. **繁体词典必须覆盖「界面真的会用到的键」，且译文是繁体**（#610）。
 *
 *    键集口径经过一次修正，这一点很关键：早先只收字面量 `t("…")`，而界面上
 *    左栏条目（`t(it.label)`）、回收区筛选桶（`t(b.label, lang)`）、导入列名
 *    （`t(name, lang)`）、命令面板导航行都是**键经变量传入**——字面量扫描收不到，
 *    于是「把 `编码修复` 的译文改回简体」这种回归能让守卫 exit 0、用例全绿，
 *    而左栏入口实际显示简体（2026-12-06 验证会话实测）。
 *
 *    现在的键集有三路来源，取并集：
 *      a. 字面量 `t("键")`（原有口径）；
 *      b. **英文词典的全部键**——它是「界面用到哪些键」的权威登记表
 *         （规则 1 已经要求源码字面量键都在里面；而变量传入的键只登记在这里）；
 *      c. 数据表里被 `t(<x>.<prop>)` 消费的中文字面量（`label: "艺术家"` 这种）。
 *
 *    缺条判定：键在键集里但没有繁体译文 → `t()` 原样返回简体 key，界面切到
 *    「繁體中文」后那一处仍是简体。译文含简体字形同样算缺陷。
 *
 *    判「是不是繁体」用仓库已装的 `zhconv` 做定点判定：把译文再转一次 `zh-Hant`，
 *    结果必须等于译文本身。用 `zh-Hant`（只换字形）而不是 `zh-TW`（还换台湾用词），
 *    与既有词典的写法一致——既有每一条都满足这个定点性质。
 *
 *    这条是硬失败（存量已在同一个 PR 里补齐，不需要棘轮）。
 *
 * 用法：node scripts/check-i18n.mjs          （CI / npm run check:i18n）
 *       node scripts/check-i18n.mjs --update （重新记录基线，只在有意保留存量时用）
 */
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { zhconv } from "zhconv";

import {
  collectDataTableKeys,
  collectTranslateKeys,
  collectTranslatedProps,
  parseDictionary,
  residualSimplifiedChars,
  zhHantOffenses,
} from "./lib/i18n-coverage.mjs";
import { collectUiChineseLiterals } from "./lib/i18n-ast.mjs";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const SRC = path.join(HERE, "..", "src");
const BASE_FILE = path.join(HERE, "i18n-baseline.json");

// ---------- 扫源码 ----------
function walk(dir, acc = []) {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) walk(p, acc);
    else if (/\.tsx?$/.test(e.name) && !p.includes(path.join("i18n", "dict."))) acc.push(p);
  }
  return acc;
}

const files = walk(SRC);

// 注释、字符串字面量里的中文不算（只抓 JSX 文本与常见的用户可见属性）
const CJK = /[\u4e00-\u9fff]/;

/** 去掉注释，避免把注释里的中文算进去 */
function stripComments(src) {
  return src.replace(/\/\*[\s\S]*?\*\//g, "").replace(/(^|[^:])\/\/.*$/gm, "$1");
}

/** 硬编码中文：JSX 文本节点 + title/placeholder/aria-label 等属性值 */
const HARDCODED_PATTERNS = [
  // >中文< 或 > 中文{
  />([^<>{}]*[\u4e00-\u9fff][^<>{}]*)</g,
  // title="中文" / placeholder="中文" / aria-label="中文" / label="中文"
  /\b(title|placeholder|aria-label|label|alt)\s*=\s*"([^"]*[\u4e00-\u9fff][^"]*)"/g,
];

const hardcodedByFile = {};
const sources = [];

for (const f of files) {
  const rel = path.relative(SRC, f).replace(/\\/g, "/");
  const raw = fs.readFileSync(f, "utf8");
  sources.push({ path: rel, text: raw });
  const src = stripComments(raw);
  let n = 0;
  for (const re of HARDCODED_PATTERNS) {
    const m = src.match(re);
    if (m) n += m.length;
  }
  if (n > 0) hardcodedByFile[rel] = n;
}

// ---------- 规则 1：英文词典齐全 ----------
const enDict = parseDictionary(fs.readFileSync(path.join(SRC, "i18n", "dict.en.ts"), "utf8"));

const literalKeys = collectTranslateKeys(sources);
const missingKeys = [...literalKeys.entries()].filter(([k]) => !enDict.has(k));

// ---------- 规则 3：繁体词典覆盖键集且是繁体（#610） ----------
// 词典里既有对象字面量、也有 `Object.assign(DICT, {…})` 追加块，两者都要读；
// 解析与判定放在 lib 里，测试 import 同一份（否则测试只是守卫的第二份实现）。
const zhHantDict = parseDictionary(
  fs.readFileSync(path.join(SRC, "i18n", "dict.zh-hant.ts"), "utf8"),
);
const toHant = (text) => zhconv(text, "zh-Hant");

// 键集 = 字面量键 ∪ 英文词典键 ∪ 数据表字面量键 ∪ AST 扫出的界面字面量键
const registry = new Map(enDict);
for (const [k, file] of literalKeys) if (!registry.has(k)) registry.set(k, file);
const tProps = collectTranslatedProps(sources);
for (const [k, file] of collectDataTableKeys(sources, tProps)) {
  if (!registry.has(k)) registry.set(k, file);
}
// AST 那一路不看「属性名叫什么」，只看语法位置：字段标签表 `{ disc_no: "碟号" }`、
// 元组表 `["disc_no", "碟号"]`、标签收集器实参 `push("已补", …)` 都能收到。
// 按属性名枚举的上一版漏掉了这三类，反例「往 TrackPage 的 FIELD_LABEL 塞一个
// 缺条键」能静默通过（2026-12-07 第 2 轮验证）。
for (const { key, file } of collectUiChineseLiterals(SRC)) {
  if (!registry.has(key)) registry.set(key, file);
}

const zhHant = zhHantOffenses(registry, zhHantDict, toHant);

// ---------- 规则 2：硬编码中文棘轮 ----------
const baseline = fs.existsSync(BASE_FILE) ? JSON.parse(fs.readFileSync(BASE_FILE, "utf8")) : {};
const update = process.argv.includes("--update");

const regressions = [];
let totalNow = 0;
let totalBase = 0;
for (const [file, n] of Object.entries(hardcodedByFile)) {
  const base = baseline[file] ?? 0;
  totalNow += n;
  totalBase += base;
  if (n > base) regressions.push({ file, now: n, base });
}
for (const [file, base] of Object.entries(baseline)) {
  if (!(file in hardcodedByFile)) totalBase += base; // 已清零的文件
}

if (update) {
  fs.writeFileSync(BASE_FILE, JSON.stringify(hardcodedByFile, null, 2), "utf8");
  console.log(`基线已更新：${Object.keys(hardcodedByFile).length} 个文件，共 ${totalNow} 处`);
  process.exit(0);
}

// ---------- 报告 ----------
console.log(`i18n 守卫
  源码 t() 字面量键：${literalKeys.size}
  英文词典：${enDict.size}
  繁体词典：${zhHantDict.size}
  受检键集（字面量 ∪ 英文词典 ∪ 数据表）：${registry.size}
  硬编码中文：${totalNow} 处（基线 ${totalBase} 处）`);

let failed = false;

if (missingKeys.length) {
  failed = true;
  console.log(`\n✗ 英文词典缺 ${missingKeys.length} 条（英文模式会露出中文）：`);
  for (const [k, file] of missingKeys.slice(0, 30)) console.log(`    ${JSON.stringify(k)}  ← ${file}`);
  if (missingKeys.length > 30) console.log(`    …还有 ${missingKeys.length - 30} 条`);
}

if (zhHant.missing.length) {
  failed = true;
  console.log(
    `\n✗ 繁体词典缺 ${zhHant.missing.length} 条（繁体模式会直接显示简体原文）：`,
  );
  for (const k of zhHant.missing.slice(0, 30)) {
    const from = registry.get(k);
    console.log(`    ${JSON.stringify(k)}  ← ${from ?? "英文词典"}`);
  }
  if (zhHant.missing.length > 30) console.log(`    …还有 ${zhHant.missing.length - 30} 条`);
} else {
  console.log("\n✓ 繁体词典覆盖受检键集（字面量 ∪ 英文词典 ∪ 数据表）");
}

if (zhHant.notTraditional.length) {
  failed = true;
  console.log(
    `\n✗ 繁体译文里还有简体字形（${zhHant.notTraditional.length} 条）：`,
  );
  for (const [k, v] of zhHant.notTraditional.slice(0, 30)) {
    const fixed = toHant(v);
    const chars = residualSimplifiedChars(v);
    // 整串没转 vs 只漏几个字，修法不同，提示也要不同：
    // 前者直接换 `shouldBe`，后者 zhconv 已经给不出正确答案，得手改。
    const hint = chars.length
      ? `手改 ${chars.map((c) => `${c.char}→${c.shouldBe}`).join("、")}`
      : `应为 ${JSON.stringify(fixed)}`;
    console.log(`    ${JSON.stringify(k)} → ${JSON.stringify(v)}  ${hint}`);
  }
  if (zhHant.notTraditional.length > 30) console.log(`    …还有 ${zhHant.notTraditional.length - 30} 条`);
}

if (regressions.length) {
  failed = true;
  console.log(`\n✗ 硬编码中文新增（棘轮）：`);
  for (const r of regressions) console.log(`    ${r.file}: ${r.base} → ${r.now}`);
} else if (totalNow < totalBase) {
  console.log(`\n✓ 硬编码中文减少 ${totalBase - totalNow} 处（${totalNow} / ${totalBase}）`);
} else {
  console.log(`\n✓ 硬编码中文未增加（${totalNow} 处存量）`);
}

process.exit(failed ? 1 : 0);
