// 对比度守卫（#486 验收 1）：**正文类文字色**在实际表面上必须达到 WCAG AA 4.5:1。
//
// 为什么是「复算」而不是断言源码文本（testing.md §1）：
// 这条验收要回答的是「用户看到的那一对前景/背景色够不够」，不是「文件里有没有某行字」。
// 所以这里和 button-contrast.test.mjs 一样：按 main.tsx 的 import 顺序复现级联，
// 把 var(--x) 解析到 tokens.css 里对应主题的实际色值，再用 WCAG 2.1 的相对亮度公式
// 算比值，期望值来自 WCAG 2.1 §1.4.3（正文 4.5:1），不是「跑一遍看输出」。
//
// 与 button-contrast.test.mjs 的分工：
//   那一条管的是**自带底色**的元素（按钮/徽标：底 = brand token，字 = ink token）；
//   这一条管的是**底色来自容器**的元素（占位符、差异箭头、时间戳等）——
//   它们的底不是自己声明的，落在哪块表面上取决于被嵌进哪个容器，
//   所以要把「所有表面 token」都当成候选底色取最差值。
//
// 覆盖的文字色（每支都在 web/src/styles 里真实用作 color）：
//   --placeholder  输入框占位符（.search input::placeholder 等）
//   --muted-soft   通知列表时间戳（.ntf-body small）
//   --text-arrow   差异视图里的「→」箭头（.diff-row .arrow 等）
//
// 变异感受力：把 --placeholder 改回 #6B7A89（浅色主题），它在 --surface-3 上是
// 3.60:1 —— 本测试红。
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

// ---------------- WCAG 2.1 相对亮度与对比度 ----------------

/** "#RGB" / "#RRGGBB" → [r, g, b]（0-255）。 */
function parseHex(value) {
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

function relativeLuminance([r, g, b]) {
  return (
    0.2126 * channelToLinear(r) +
    0.7152 * channelToLinear(g) +
    0.0722 * channelToLinear(b)
  );
}

/** WCAG 2.1 对比度：1.0 – 21.0。 */
function contrastRatio(fg, bg) {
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

// ---------------- 断言表 ----------------

/**
 * 文字色 → 必须能读的所有候选底色。
 *
 * 底色取「表面 token」而不是具体选择器：这些文字元素自己没有底色，
 * 底色由容器决定，而容器在这套设计里只有那么几种表面（卡片 / 面板 / 输入框 /
 * 三级表面 / 页面底 / 表单底）。逐个取最差值 = 无论被嵌进哪块表面都够读。
 */
const TEXT_COLORS = [
  { name: "--placeholder", where: "输入框占位符（.search input::placeholder）" },
  { name: "--muted-soft", where: "通知列表时间戳（.ntf-body small）" },
  { name: "--text-arrow", where: "差异视图箭头（.diff-row .arrow）" },
];

const SURFACES = [
  "--surface",
  "--surface-solid",
  "--surface-2",
  "--surface-3",
  "--bg",
  "--field",
];

for (const theme of ["light", "dark"]) {
  const tokens = THEMES[theme];
  for (const { name, where } of TEXT_COLORS) {
    test(`${theme}：${name}（${where}）在所有表面上 ≥ 4.5:1`, () => {
      const declared = tokens.get(name);
      assert.ok(declared, `tokens.css 的 ${theme} 主题里没有定义 ${name}`);
      const fg = toRgb(declared, tokens);
      assert.ok(fg, `${name} 的值不是纯色：${declared}`);

      let worst = { ratio: Infinity, surface: null };
      for (const surface of SURFACES) {
        const bg = toRgb(tokens.get(surface) ?? "", tokens);
        assert.ok(bg, `${surface} 的值不是纯色：${tokens.get(surface)}`);
        const ratio = contrastRatio(fg, bg);
        if (ratio < worst.ratio) worst = { ratio, surface };
      }
      assert.ok(
        worst.ratio >= 4.5,
        `${theme} ${name}（${declared}）在 ${worst.surface} 上只有 ` +
          `${worst.ratio.toFixed(2)}:1 < 4.5:1（WCAG 2.1 §1.4.3 正文下限）`,
      );
    });
  }
}

// ---------------- 自检：公式本身对不对 ----------------

test("WCAG 对比度公式：黑/白 = 21、#767676/白 ≈ 4.54（手算 oracle）", () => {
  const ratio = (a, b) => contrastRatio(parseHex(a), parseHex(b));
  assert.equal(Math.round(ratio("#000000", "#ffffff") * 1000) / 1000, 21);
  assert.equal(Math.round(ratio("#767676", "#ffffff") * 100) / 100, 4.54);
  assert.equal(
    Math.round(ratio("#ffffff", "#767676") * 100) / 100,
    4.54,
  );
});
