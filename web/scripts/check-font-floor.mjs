// 构建前守卫：正文字号下限 12px（#486 验收 2）。
//
// 为什么是构建守卫而不是测试：这是一条全站静态约束（同 check-color-scheme），
// 要能挡住任何新增的 9/10/10.5/11px 声明；行为测试只抽查页面上可见元素的计算字号，
// 挡不住「某个还没被抽到的组件里又写了 11px」。
//
// 扫描范围：web/src 下的 .css / .ts / .tsx。
// - CSS：font-size 直接写 px，或 var(--x)（沿 tokens.css 解析到 px）。
// - TSX：内联 style 的 fontSize: 11 / "11px" / "var(--x)"。
// - tokens.css：--text-* / --f-* / --t-* 阶梯定义本身也必须 ≥12px。
// 非 px（inherit / em / % / calc）无法静态求值，跳过。
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const WEB = path.join(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const FLOOR = 12;
const problems = [];

function walk(dir, acc = []) {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) walk(p, acc);
    else if (/\.(css|ts|tsx)$/.test(e.name)) acc.push(p);
  }
  return acc;
}

const rel = (p) => path.relative(WEB, p).replace(/\\/g, "/");

/** 注释里的字样不算声明。 */
function stripComments(src) {
  return src
    .replace(/\/\*[\s\S]*?\*\//g, (m) => m.replace(/[^\n]/g, " "))
    .replace(/(^|[^:])\/\/.*$/gm, (m, lead) => lead + " ".repeat(Math.max(0, m.length - lead.length)));
}

// ---------------- tokens.css：字号阶梯 ----------------
const tokensFile = path.join(SRC, "styles", "tokens.css");
const tokensSrc = stripComments(fs.readFileSync(tokensFile, "utf8"));
const tokens = new Map();
for (const m of tokensSrc.matchAll(/--([\w-]+)\s*:\s*([^;]+);/g)) {
  tokens.set(`--${m[1]}`, m[2].trim());
}

const pxOf = (value) => {
  const m = /^(-?\d+(?:\.\d+)?)px$/.exec(value.trim());
  return m ? Number(m[1]) : null;
};

/** var(--x[, fallback]) → 解析到 px；解析不出返回 null。 */
function resolvePx(value, seen = new Set()) {
  const direct = pxOf(value);
  if (direct !== null) return direct;
  const m = /^var\(\s*(--[\w-]+)\s*(?:,\s*([^)]*))?\)$/.exec(value.trim());
  if (!m) return null;
  const name = m[1];
  if (seen.has(name)) return null;
  seen.add(name);
  if (tokens.has(name)) {
    const resolved = resolvePx(tokens.get(name), seen);
    if (resolved !== null) return resolved;
  }
  return m[2] ? resolvePx(m[2], seen) : null;
}

// 阶梯 token 本身小于 12px 也是违规（即使暂时没被引用）。
for (const [name, value] of tokens) {
  if (!/^--(?:text|f|t)-/.test(name)) continue;
  const px = resolvePx(value);
  if (px !== null && px < FLOOR) {
    problems.push(`src/styles/tokens.css: ${name} = ${value}（小于 ${FLOOR}px）`);
  }
}

// ---------------- CSS / TSX 声明 ----------------
const CSS_DECL = /font-size\s*:\s*([^;}\n]+)/g;
const TSX_DECL = /fontSize\s*:\s*(?:"([^"]*)"|'([^']*)'|\{?\s*(-?\d+(?:\.\d+)?)\s*\}?)/g;

for (const file of walk(SRC)) {
  if (file === tokensFile) continue; // 上面已按 token 定义检查
  const lines = stripComments(fs.readFileSync(file, "utf8")).split(/\r?\n/);
  const isCss = file.endsWith(".css");
  lines.forEach((line, i) => {
    const re = isCss ? CSS_DECL : TSX_DECL;
    re.lastIndex = 0;
    let m;
    while ((m = re.exec(line))) {
      let raw;
      if (isCss) raw = m[1];
      else raw = m[1] ?? m[2] ?? `${m[3]}px`;
      raw = raw.trim();
      const px = resolvePx(raw);
      if (px === null) continue; // inherit / em / % / calc：静态不可知
      if (px < FLOOR) {
        problems.push(`${rel(file)}:${i + 1}: font-size ${px}px（${raw}），小于 ${FLOOR}px`);
      }
    }
  });
}

if (problems.length) {
  console.error(`\n✗ 字号下限守卫：发现 ${problems.length} 处小于 ${FLOOR}px 的字号\n`);
  for (const p of problems) console.error("  " + p);
  console.error(`\n改法：最小一级用 var(--f-xs)（${FLOOR}px），或收敛到 --text-* 阶梯。`);
  process.exit(1);
}
console.log(`✓ 字号下限守卫通过（web/src 全部 font-size ≥ ${FLOOR}px，阶梯最小一级 ${FLOOR}px）`);
