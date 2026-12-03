// 按钮/徽标文字对比度：用 WCAG 2.1 公式复算「实际发货的那份样式表」。
//
// 为什么是这种形状（而不是 e2e 读 getComputedStyle）：
//   CSS 只在浏览器里级联，node:test 里没有布局引擎；而这条验收（#486 验收 1）
//   要的是**用户看到的那一对前景/背景色**是否达到 4.5:1。所以这里按 main.tsx 的
//   import 顺序复现级联（同特异性下后出现的规则覆盖前面），把 `var(--x)` 解析到
//   tokens.css 里对应主题的实际色值，再用 WCAG 相对亮度算比值。
//   期望值来源是 WCAG 2.1 §1.4.3（正文 4.5:1），不是「跑一遍看输出」。
//
// 变异感受力：把 .btn-primary 的 color 改回 var(--primary-ink)（#FFFFFF），
// 深色主题下 #E2613B 上的比值是 3.50 → 本测试红。
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const WEB = path.join(path.dirname(fileURLToPath(import.meta.url)), "..");
const STYLES = path.join(WEB, "src", "styles");

/** main.tsx 的 import 顺序 = 级联顺序（最后 import 的覆盖前面的）。 */
const CASCADE = [
  "tokens.css",
  "scrollbar.css",
  "app.css",
  "fix-mobile.css",
  "screens.css",
  "views.css",
  "responsive.css",
  "shell.css",
  "page-review.css",
  "page-flow.css",
  "page-misc.css",
  "browse-view.css",
  "page-match.css",
  "components.css",
];

const read = (name) => fs.readFileSync(path.join(STYLES, name), "utf8");
const stripComments = (css) => css.replace(/\/\*[\s\S]*?\*\//g, "");

// ---------------- 颜色与对比度（WCAG 2.1） ----------------

/** "#RGB" / "#RRGGBB" → [r, g, b]（0-255）。 */
export function parseHex(value) {
  const m = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(value.trim());
  if (!m) return null;
  let hex = m[1];
  if (hex.length === 3) hex = hex.split("").map((c) => c + c).join("");
  return [0, 2, 4].map((i) => parseInt(hex.slice(i, i + 2), 16));
}

function channelToLinear(c8) {
  const c = c8 / 255;
  return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
}

/** WCAG 2.1 相对亮度。 */
export function relativeLuminance([r, g, b]) {
  return (
    0.2126 * channelToLinear(r) +
    0.7152 * channelToLinear(g) +
    0.0722 * channelToLinear(b)
  );
}

/** WCAG 2.1 对比度：1.0 – 21.0。 */
export function contrastRatio(fg, bg) {
  const l1 = relativeLuminance(fg);
  const l2 = relativeLuminance(bg);
  const [hi, lo] = l1 > l2 ? [l1, l2] : [l2, l1];
  return (hi + 0.05) / (lo + 0.05);
}

// ---------------- 设计变量 ----------------

/** 从 tokens.css 取出一个主题块里的 `--name: value` 映射。 */
function tokenBlock(css, startPattern) {
  const start = css.search(startPattern);
  if (start < 0) throw new Error(`tokens.css: 找不到 ${startPattern}`);
  const open = css.indexOf("{", start);
  const close = css.indexOf("}", open);
  if (open < 0 || close < 0) throw new Error("tokens.css: 主题块没有闭合");
  const body = css.slice(open + 1, close);
  const map = new Map();
  for (const m of body.matchAll(/(--[\w-]+)\s*:\s*([^;]+);/g)) {
    map.set(m[1], m[2].trim());
  }
  return map;
}

const TOKENS_CSS = stripComments(read("tokens.css"));
const LIGHT_TOKENS = tokenBlock(TOKENS_CSS, /^:root\s*\{/m);
const THEMES = {
  light: LIGHT_TOKENS,
  // 深色块只覆盖一部分变量，其余继承 :root —— 变量也要按级联合并。
  dark: new Map([
    ...LIGHT_TOKENS,
    ...tokenBlock(TOKENS_CSS, /:root\[data-theme="dark"\]\s*\{/),
  ]),
};

/** 反复展开 var(--x[, fallback])，直到没有变量或不再变化。 */
function resolve(value, tokens) {
  let out = value;
  for (let i = 0; i < 10; i++) {
    const next = out.replace(
      /var\(\s*(--[\w-]+)\s*(?:,\s*([^()]*(?:\([^()]*\)[^()]*)*))?\)/g,
      (_, name, fallback) => tokens.get(name) ?? (fallback ?? `var(${name})`),
    );
    if (next === out) break;
    out = next;
  }
  return out.trim();
}

/** 把声明值解析成 RGB；渐变/透明度等非纯色返回 null（不计入对比度断言）。 */
function toRgb(value, tokens) {
  const v = resolve(value, tokens);
  if (!v.includes("var(")) {
    const hex = parseHex(v);
    if (hex) return hex;
  }
  return null;
}

// ---------------- 极简 CSS 解析（只取顶层规则） ----------------

/** 取某选择器在级联里的「最后一次声明」：base 与 hover 分开收集。 */
function resolvePair(selector) {
  const base = new Map();
  const hover = new Map();
  for (const file of CASCADE) {
    const css = read(file);
    const text = stripComments(css);
    // 顶层规则的选择器 + 声明（跳过 @media 内部）。
    let depth = 0;
    let selectorBuf = "";
    let declBuf = "";
    let active = null;
    for (let i = 0; i < text.length; i++) {
      const ch = text[i];
      if (ch === "{") {
        depth += 1;
        if (depth === 1) {
          active = selectorBuf.trim();
          selectorBuf = "";
          declBuf = "";
          continue;
        }
      } else if (ch === "}") {
        depth -= 1;
        if (depth === 0) {
          if (active) applyRule(active, declBuf, base, hover, selector);
          active = null;
          continue;
        }
      }
      if (depth === 0 && ch !== "{") selectorBuf += ch;
      else if (depth === 1) declBuf += ch;
    }
  }
  return { base, hover };
}

function selectorMatches(part, target) {
  const s = part.trim().replace(/\s+/g, " ");
  if (s === target) return true;
  // 复合态：.btn-primary:hover:not([disabled]) / .btn-primary.btn-lg 等
  return s.startsWith(target) && /^[:.[]/.test(s.slice(target.length));
}

function applyRule(selectorText, declText, base, hover, target) {
  const isHover = selectorText.includes(":hover");
  for (const part of selectorText.split(",")) {
    if (!selectorMatches(part, target)) continue;
    const sink = isHover ? hover : base;
    for (const m of declText.matchAll(/([\w-]+)\s*:\s*([^;]+);/g)) {
      sink.set(m[1].trim(), m[2].trim());
    }
  }
}

// ---------------- 测试 ----------------

test("WCAG 对比度公式：黑/白 = 21、#767676/白 ≈ 4.54、对称", () => {
  const black = parseHex("#000000");
  const white = parseHex("#ffffff");
  assert.equal(Math.round(contrastRatio(black, white) * 1000) / 1000, 21);
  assert.equal(
    Math.round(contrastRatio(white, black) * 1000) / 1000,
    21,
  );
  // 灰阶 118 是 WCAG 文档里 4.54:1 的经典例子（手算 oracle，不是跑实现读出来的）
  const grey = parseHex("#767676");
  assert.equal(Math.round(contrastRatio(grey, white) * 100) / 100, 4.54);
  assert.equal(
    Math.round(contrastRatio(white, grey) * 100) / 100,
    4.54,
  );
});

const CASES = [
  { name: "主按钮 .btn-primary", selector: ".btn-primary" },
  { name: "危险按钮 .btn-danger", selector: ".btn-danger" },
  { name: "主色徽标 .badge", selector: ".badge" },
];

for (const theme of ["light", "dark"]) {
  for (const { name, selector } of CASES) {
    test(`${theme}：${name} 文字对比度 ≥ 4.5:1（含 hover）`, () => {
      const tokens = THEMES[theme];
      const { base, hover } = resolvePair(selector);
      assert.ok(base.size > 0, `找不到 ${selector} 的顶层规则`);
      const states = [
        ["常态", base],
        ["hover", new Map([...base, ...hover])],
      ];
      for (const [state, decls] of states) {
        const color = decls.get("color");
        const background = decls.get("background") ?? decls.get("background-color");
        assert.ok(color, `${selector}（${state}）没有 color 声明`);
        assert.ok(background, `${selector}（${state}）没有 background 声明`);
        const fg = toRgb(color, tokens);
        const bg = toRgb(background, tokens);
        assert.ok(fg, `${selector}（${state}）前景色不是纯色：${color}`);
        assert.ok(bg, `${selector}（${state}）背景色不是纯色：${background}`);
        const ratio = contrastRatio(fg, bg);
        assert.ok(
          ratio >= 4.5,
          `${theme} ${selector}（${state}）对比度 ${ratio.toFixed(2)}:1 < 4.5:1` +
            `（前景 ${resolve(color, tokens)} / 背景 ${resolve(background, tokens)}）`,
        );
      }
    });
  }
}
