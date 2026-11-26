#!/usr/bin/env node
/**
 * i18n 守卫（界面重设计 V1 · S7）
 *
 * 两条规则：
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
 * 用法：node scripts/check-i18n.mjs          （CI / npm run check:i18n）
 *       node scripts/check-i18n.mjs --update （重新记录基线，只在有意保留存量时用）
 */
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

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
const usedKeys = new Map();

for (const f of files) {
  const rel = path.relative(SRC, f).replace(/\\/g, "/");
  const raw = fs.readFileSync(f, "utf8");
  const src = stripComments(raw);
  let n = 0;
  for (const re of HARDCODED_PATTERNS) {
    const m = src.match(re);
    if (m) n += m.length;
  }
  if (n > 0) hardcodedByFile[rel] = n;

  // t("key") 用到的 key
  const tRe = /\bt\(\s*"((?:[^"\\]|\\.)*)"/g;
  let mm;
  while ((mm = tRe.exec(src))) {
    if (!usedKeys.has(mm[1])) usedKeys.set(mm[1], rel);
  }
}

// ---------- 规则 1：英文词典齐全 ----------
const enSrc = fs.readFileSync(path.join(SRC, "i18n", "dict.en.ts"), "utf8");
const enKeys = new Set();
const keyRe = /"((?:[^"\\]|\\.)*)"\s*:\s*"/g;
let m;
while ((m = keyRe.exec(enSrc))) enKeys.add(m[1]);

const missingKeys = [...usedKeys.entries()].filter(([k]) => !enKeys.has(k));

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
  源码 t() 键：${usedKeys.size}
  英文词典：${enKeys.size}
  硬编码中文：${totalNow} 处（基线 ${totalBase} 处）`);

let failed = false;

if (missingKeys.length) {
  failed = true;
  console.log(`\n✗ 英文词典缺 ${missingKeys.length} 条（英文模式会露出中文）：`);
  for (const [k, file] of missingKeys.slice(0, 30)) console.log(`    ${JSON.stringify(k)}  ← ${file}`);
  if (missingKeys.length > 30) console.log(`    …还有 ${missingKeys.length - 30} 条`);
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
