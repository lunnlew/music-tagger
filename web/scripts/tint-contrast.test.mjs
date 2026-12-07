// 对比度守卫（#608 / 裁决 #620 选项 1）：
// **同族品牌色压在同族半透明 tint 上**时，文字必须达到 WCAG AA 4.5:1。
//
// 为什么单独一条：既有两条守卫都不覆盖这一组——
//   button-contrast.test.mjs  管「自带纯色底」的按钮/徽标（底 = brand token，字 = ink token）；
//   contrast.test.mjs         管「底来自容器表面」的正文文字（把表面 token 当候选底取最差值）。
// 而 .pill-ok / .badge.wait / .reason 这类元素的底是**同族颜色的半透明 tint**，
// 合成到 --surface-3 上之后，原来的 --success / --warning / --primary / --accent
// 分别只有 3.85 / 3.80 / 3.61 / 3.97:1（浅色），深色更差（--primary 3.13:1）。
//
// 口径（#608 验收）：这些元素改用 --*-on-tint 支，底色侧继续用原色
// ⇒ 观感只在这些小面积文字上变化，按钮/状态点/进度条不变。
//
// 两条断言，都按「实际合成后的颜色」复算，不断言源码文本：
//   ① token：--*-on-tint 在两套主题里都有定义，且压在本族全部 tint × 全部表面上 ≥ 4.5:1；
//   ② 使用点：级联后「元素自带本族半透明 tint 底」的每个选择器，复算文字 ≥ 4.5:1。
//      不管文字用的是 --*-on-tint 还是别的 token（写死的 rgba 底也一样抓得到）；
//      把任一选择器改回 var(--primary) / var(--success) 等原色，这条就红。
//   ③ 非本族的半透明底（#729）：步骤圆底（--track）与危险选项标题（--tint-danger）。
//      这类元素的底色来自父级或另一条规则，扫描抓不到，故把「选择器 → 底 token」写死。
//
// #729 补入 danger 族与上述 ③ 两项：--danger 压 tint-danger 深色只有 3.69:1、
// 深色 --muted 压 --track 只有 4.29:1。
//
// 变异感受力（实测）：在 base（未修）上本条红 10 条 test（token 8 条 + 使用点 2 条；
// 浅色 20 个选择器、深色 8 个选择器不达 4.5:1）；
// 把 .pill-busy 的 color 改回 var(--accent) ⇒ 只红那一条（3.97:1）；
// 删掉某个选择器的规则或 color 声明 ⇒ 下面那张 MUST_COVER 清单把它抓成「消失」。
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

/** 本守卫覆盖的四族；danger 由 #729 补入（#608 当时登记为范围外残余）。 */
const FAMILIES = {
  primary: { token: "--primary", tints: ["--primary-soft", "--tint-primary"] },
  accent: { token: "--accent", tints: ["--tint-accent"] },
  success: { token: "--success", tints: ["--success-soft", "--tint-success"] },
  warning: { token: "--warning", tints: ["--warning-soft", "--tint-warning"] },
  danger: { token: "--danger", tints: ["--danger-soft", "--tint-danger"] },
};

/** #729：**不在同族 tint 家族里**、但同样是半透明底上的文字。
 *  这些选择器在级联后只有 color、没有自己的 background（底来自父级或另一条规则），
 *  所以上面「同族 tint」的自动扫描抓不到，只能把「选择器 → 底 token」这对关系写死。
 *  底色或选择器被换掉、文字改回不过线的 token，这里都会红。 */
const TINT_TEXT = [
  { note: "步骤圆底", tint: "--track", selectors: [".step b", ".wiz-step > b"] },
  {
    note: "危险选项标题",
    tint: "--tint-danger",
    selectors: [".opt-row.danger .opt-body b"],
  },
];

/** #608 / #729 点名的使用点：规则被删掉、或 color/background 声明丢失时，它们会从复算集合里消失，
 *  所以单独钉一张「必须仍在集合里」的清单（仍按行为口径：选择器必须真的解析出这对颜色）。 */
const MUST_COVER = [
  ".shell-cover-ph",
  ".og-tmpl .chip:hover",
  ".og-opath",
  ".fc.on",
  ".ttip",
  ".src-ico",
  ".src-ico.warn",
  ".lock-ico",
  ".plugin-hero .ico",
  ".ru-ico",
  ".reason",
  ".reason.info",
  ".diff-row2 .badge-mini",
  ".pill-pending",
  ".pill-busy",
  ".shell-main .badge.ok",
  ".shell-main .badge.wait",
  ".shell-main .badge.busy",
  ".diff-row .new",
  ".diff-row.conflict .new",
  // #729：danger 族
  ".badge.fail",
  ".pill-warn",
  ".dangerbar",
  ".reason.hot",
  ".onb-err",
  ".shell-main .badge.fail",
];

const SURFACES = [
  "--surface",
  "--surface-solid",
  "--surface-2",
  "--surface-3",
  "--bg",
  "--field",
];

const read = (name) => fs.readFileSync(path.join(STYLES, name), "utf8");
const stripComments = (css) => css.replace(/\/\*[\s\S]*?\*\//g, "");

// ---------------- WCAG 2.1 相对亮度与对比度 ----------------

function parseHex(value) {
  const m = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(value.trim());
  if (!m) return null;
  let hex = m[1];
  if (hex.length === 3) hex = hex.split("").map((c) => c + c).join("");
  return [0, 2, 4].map((i) => parseInt(hex.slice(i, i + 2), 16));
}

function parseRgba(value) {
  const m = /^rgba?\(\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)\s*(?:,\s*([\d.]+)\s*)?\)$/i.exec(
    value.trim(),
  );
  if (!m) return null;
  return {
    r: Number(m[1]),
    g: Number(m[2]),
    b: Number(m[3]),
    a: m[4] === undefined ? 1 : Number(m[4]),
  };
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

function contrastRatio(fg, bg) {
  const l1 = relativeLuminance(fg);
  const l2 = relativeLuminance(bg);
  const [hi, lo] = l1 > l2 ? [l1, l2] : [l2, l1];
  return (hi + 0.05) / (lo + 0.05);
}

/** 半透明前景合成到不透明背景上。 */
function compositeOver(fg, bg) {
  return [0, 1, 2].map((i) =>
    Math.round(fg.a * [fg.r, fg.g, fg.b][i] + (1 - fg.a) * bg[i]),
  );
}

// ---------------- 设计变量 ----------------

function tokenBlock(css, startPattern) {
  const start = css.search(startPattern);
  if (start < 0) throw new Error(`tokens.css: 找不到 ${startPattern}`);
  const open = css.indexOf("{", start);
  const close = css.indexOf("}", open);
  if (open < 0 || close < 0) throw new Error("tokens.css: 主题块没有闭合");
  const map = new Map();
  for (const m of css.slice(open + 1, close).matchAll(/(--[\w-]+)\s*:\s*([^;]+);/g)) {
    map.set(m[1], m[2].trim());
  }
  return map;
}

const TOKENS_CSS = stripComments(read("tokens.css"));
const LIGHT_TOKENS = tokenBlock(TOKENS_CSS, /^:root\s*\{/m);
const THEMES = {
  light: LIGHT_TOKENS,
  dark: new Map([
    ...LIGHT_TOKENS,
    ...tokenBlock(TOKENS_CSS, /:root\[data-theme="dark"\]\s*\{/),
  ]),
};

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

const toRgb = (value, tokens) => parseHex(resolve(value, tokens));
const toRgba = (value, tokens) => parseRgba(resolve(value, tokens));

// ---------------- 级联：每个选择器最终生效的 color / background ----------------

function effectiveStyles() {
  const result = new Map();
  for (const file of CASCADE) {
    const text = stripComments(read(file));
    const stack = [];
    let pending = "";
    for (const ch of text) {
      if (ch === "{") {
        let selector;
        if (stack.length === 0) {
          selector = pending.trim();
        } else {
          const parent = stack[stack.length - 1];
          const cut = parent.decl.lastIndexOf(";");
          if (cut >= 0) {
            selector = parent.decl.slice(cut + 1).trim();
            parent.decl = parent.decl.slice(0, cut + 1);
          } else {
            selector = parent.decl.trim();
            parent.decl = "";
          }
        }
        pending = "";
        stack.push({ selector, decl: "" });
      } else if (ch === "}") {
        const block = stack.pop();
        pending = "";
        if (block && !block.selector.startsWith("@")) {
          const color = /(^|;)\s*color\s*:\s*([^;]+)/.exec(block.decl);
          const background =
            /(^|;)\s*background-color\s*:\s*([^;]+)/.exec(block.decl) ??
            /(^|;)\s*background\s*:\s*([^;]+)/.exec(block.decl);
          for (const part of block.selector.split(",")) {
            const sel = part.trim().replace(/\s+/g, " ");
            if (!sel) continue;
            const cur = result.get(sel) ?? {
              file: null,
              color: null,
              background: null,
            };
            if (color) {
              cur.color = { value: color[2].trim(), file };
            }
            if (background) {
              cur.background = { value: background[2].trim(), file };
            }
            cur.file = file;
            result.set(sel, cur);
          }
        }
      } else if (stack.length === 0) {
        pending += ch;
      } else {
        stack[stack.length - 1].decl += ch;
      }
    }
  }
  return result;
}

const EFFECTIVE = effectiveStyles();

/** 给定前景色 + 半透明底，返回它在所有表面合成后的最差比值。 */
function worstOnTint(fg, tint, tokens) {
  let worst = { ratio: Infinity, surface: null };
  for (const surface of SURFACES) {
    const surfaceRgb = toRgb(tokens.get(surface) ?? "", tokens);
    assert.ok(surfaceRgb, `${surface} 的值不是纯色：${tokens.get(surface)}`);
    const bg = compositeOver(tint, surfaceRgb);
    const ratio = contrastRatio(fg, bg);
    if (ratio < worst.ratio) worst = { ratio, surface };
  }
  return worst;
}

// ---------------- 断言①：token 取值 ----------------

for (const theme of ["light", "dark"]) {
  const tokens = THEMES[theme];
  for (const [family, { tints }] of Object.entries(FAMILIES)) {
    const name = `--${family}-on-tint`;
    test(`${theme}：${name} 压在本族全部 tint 上 ≥ 4.5:1`, () => {
      const declared = tokens.get(name);
      assert.ok(declared, `tokens.css 的 ${theme} 主题里没有定义 ${name}`);
      const fg = toRgb(declared, tokens);
      assert.ok(fg, `${name} 的值不是纯色：${declared}`);
      for (const tintName of tints) {
        const tint = toRgba(tokens.get(tintName) ?? "", tokens);
        assert.ok(tint, `${tintName} 不是 rgba 半透明色：${tokens.get(tintName)}`);
        const worst = worstOnTint(fg, tint, tokens);
        assert.ok(
          worst.ratio >= 4.5,
          `${theme} ${name}（${declared}）合成在 ${tintName} 上、最差表面 ` +
            `${worst.surface} 只有 ${worst.ratio.toFixed(2)}:1 < 4.5:1（WCAG 2.1 §1.4.3）`,
        );
      }
    });
  }
}

// ---------------- 断言②：使用点（级联后实际生效的颜色） ----------------

for (const theme of ["light", "dark"]) {
  const tokens = THEMES[theme];

  // 「本族 tint」= 该族两个 tint token 在**本主题**下解析出的 rgba 值。
  // 用解析后的值比较，而不是选择器里写了哪支 var：这样把底换成写死的 rgba 也照样被抓到。
  const familyTints = Object.entries(FAMILIES).map(([family, { tints }]) => ({
    family,
    values: tints.map((name) => resolve(tokens.get(name) ?? "", tokens)),
  }));

  const pairs = [];
  for (const [selector, rule] of EFFECTIVE) {
    if (!rule.color || !rule.background) continue;
    const bgResolved = resolve(rule.background.value, tokens);
    const familyEntry = familyTints.find(({ values }) => values.includes(bgResolved));
    if (!familyEntry) continue;
    const tint = parseRgba(bgResolved);
    if (!tint) continue;
    const fg = toRgb(rule.color.value, tokens);
    if (!fg) continue;
    const worst = worstOnTint(fg, tint, tokens);
    pairs.push({
      selector,
      family: familyEntry.family,
      fg: rule.color.value,
      tint: rule.background.value,
      ...worst,
    });
  }

  test(`${theme}：找到足够多的「同族 tint 底」使用点（防止解析退化成空转）`, () => {
    assert.ok(
      pairs.length >= 20,
      `只找到 ${pairs.length} 个使用点，级联解析可能已失效（基线约 100 个）`,
    );
  });

  test(`${theme}：每个同族 tint 底上的文字都 ≥ 4.5:1`, () => {
    const bad = pairs.filter((p) => p.ratio < 4.5).sort((a, b) => a.ratio - b.ratio);
    assert.deepEqual(
      bad.map(
        (p) =>
          `${p.selector} [${p.fg} on ${p.tint}] ${p.ratio.toFixed(2)}:1 @${p.surface}`,
      ),
      [],
      `${theme} 有 ${bad.length} 个选择器压在同族 tint 上不达 4.5:1` +
        `（应改用 --<族>-on-tint）`,
    );
  });

  test(`${theme}：#608 点名的使用点都还在复算集合里（规则被删会红）`, () => {
    const missing = MUST_COVER.filter((sel) => !pairs.some((p) => p.selector === sel));
    assert.deepEqual(
      missing,
      [],
      `${theme} 有 ${missing.length} 个使用点从复算集合里消失（规则或 color/background 声明被删）`,
    );
  });
}

// ---------------- 断言③：非本族的半透明底（#729） ----------------

for (const theme of ["light", "dark"]) {
  const tokens = THEMES[theme];
  for (const { note, tint, selectors } of TINT_TEXT) {
    test(`${theme}：${note}的文字压在半透明底上 ≥ 4.5:1`, () => {
      const tintRaw = tokens.get(tint) ?? "";
      const rgba = parseRgba(resolve(tintRaw, tokens));
      assert.ok(rgba, `${tint} 不是 rgba 半透明色：${tintRaw}`);
      for (const sel of selectors) {
        const rule = EFFECTIVE.get(sel);
        assert.ok(rule?.color, `${sel} 在级联后没有 color 声明（规则被删会红）`);
        const fg = toRgb(rule.color.value, tokens);
        assert.ok(fg, `${sel} 的 color 不是纯色：${rule.color.value}`);
        const worst = worstOnTint(fg, rgba, tokens);
        assert.ok(
          worst.ratio >= 4.5,
          `${theme} ${sel}（${rule.color.value}）压 ${tint} 合成在 ${worst.surface} 上只有 ` +
            `${worst.ratio.toFixed(2)}:1 < 4.5:1（WCAG 2.1 §1.4.3）`,
        );
      }
    });
  }
}

// ---------------- 自检：公式本身对不对 ----------------

test("WCAG 对比度公式：黑/白 = 21、#767676/白 ≈ 4.54（手算 oracle）", () => {
  const ratio = (a, b) => contrastRatio(parseHex(a), parseHex(b));
  assert.equal(Math.round(ratio("#000000", "#ffffff") * 1000) / 1000, 21);
  assert.equal(Math.round(ratio("#767676", "#ffffff") * 100) / 100, 4.54);
});
