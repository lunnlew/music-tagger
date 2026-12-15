// 对比度守卫（#486 验收 1）：**正文类文字色**在实际表面上必须达到 WCAG AA 4.5:1。
//
// 为什么是「复算生效值」而不是断言源码文本（testing.md §1）：
// 这条验收要回答的是「用户看到的那一对前景/背景色够不够」，不是「文件里有没有某行字」。
// 所以这里按 main.tsx 的 import 顺序复现级联（见 lib/theme-contrast.mjs），把
// color 声明里的 var(--x) 解析到当前生效主题（tokens.generated.css：6 套皮肤 × 昼夜）
// 的实际色值（含 color-mix(in srgb, …) / rgb 空格语法），再用 WCAG 2.1 相对亮度算比值。
// 期望值来自 WCAG 2.1 §1.4.3（正文 4.5:1），不是「跑一遍看输出」。
//
// 与 button-contrast.test.mjs 的分工：
//   那一条管的是**自带纯色底**的元素（按钮/徽标：底 = brand token，字 = ink token）；
//   这一条管的是**底色来自容器**的元素（占位符、差异箭头、时间戳等）——
//   它们的底不是自己声明的，落在哪块表面上取决于被嵌进哪个容器，
//   所以要把「所有表面 token」都当成候选底色取最差值。
//
// 两条断言，都要：
//   ① token 本身：这几支在全部皮肤 × 昼夜里的取值，在所有表面上都够读；
//   ② 使用点：这些 token 在 CSS 里真实被用作 color 的那些选择器，
//      按级联算出**最终生效**的颜色（不是「它引用了哪个 token」），
//      再验一次。这样把使用点的颜色改成写死的字面量、或者引用另一支 token，
//      都会在这里被抓住——只锁 token 取值是抓不到的。
//
// 覆盖的文字色与使用点（每支都在 web/src/styles 里真实用作 color）：
//   --color-text       正文主色
//   --color-text-muted 次要正文 / 输入框占位符 / 弱化标签
//   --color-text-soft  通知列表时间戳（.ntf-body small）
//   --none-ink          「无 / 未匹配」这类弱化标签
//   --text-quiet-2      比 muted 更弱的一档
//   --text-arrow        差异视图里的「→」箭头（.diff-row .arrow 等）
//   --accent-warm       待复核暖色强调（.shell-main .badge.wait，透明底）
//
// 变异感受力（两条都实测过，改了就红）：
//   ① 把 zhuqing 浅色主题的 text-soft 改回 #5C6B64 → 在 sunken 上只有 4.47:1；
//   ② 把 .diff-row .arrow 的 color 改成写死的 #7A8593 → 绕过 token 也一样红。
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  SKINS,
  THEMES,
  getThemeTokens,
  getEffectiveStyle,
  parseColor,
  formatColor,
  contrastRatio,
  listUsedVars,
} from "./lib/theme-contrast.mjs";

// ---------------- 断言表 ----------------

/**
 * 文字色 → 它的真实使用点（选择器）。
 *
 * 用法：既要验 token 取值，也要验使用点最终生效的颜色。
 *
 * `usages` 为空的支只做**取值**断言——它们的使用点遍布全站（`--color-text-muted` 有几百处），
 * 逐个列出来会变成一份需要人工同步的清单；取值断言已经能挡住「把这支调暗」这类改动。
 */
const TEXT_COLORS = [
  {
    name: "--color-text",
    where: "正文主色",
    usages: [],
  },
  {
    name: "--color-text-muted",
    where: "次要正文（说明、标签、计数）与输入框占位符",
    usages: [
      ".search input::placeholder",
      ".cmdk-input input::placeholder",
      '.browse-view .bv-search input[type="search"]::placeholder',
      "input::placeholder",
      "textarea::placeholder",
      ".frow .fv.empty",
      ".tp-row .none",
      ".bv-dot",
      // 状态层把常态徽标改成透明底中性字，底由 .shell-main 表面决定
      ".shell-main .badge.ok",
    ],
  },
  {
    name: "--color-text-soft",
    where: "通知列表时间戳（.ntf-body small）",
    usages: [".ntf-body small"],
  },
  {
    name: "--none-ink",
    where: "「无 / 未匹配」这类弱化标签",
    usages: [],
  },
  {
    name: "--text-quiet-2",
    where: "比 muted 更弱的一档",
    usages: [],
  },
  {
    name: "--text-arrow",
    where: "差异视图箭头（.diff-row .arrow 等）",
    usages: [
      ".diff-row .arrow",
      ".gc-arrow",
      ".dup-diff-row .arrow",
      ".diff-row2 .arrow",
      ".diff-row2 .now::after",
      ".diff-row2 .to::before",
      ".dup-diff-row .to::before",
    ],
  },
  {
    name: "--accent-warm",
    where: "待复核暖色强调（透明底，唯一第二色相）",
    usages: [".shell-main .badge.wait"],
  },
];

/**
 * 候选底色 = 全部表面 token。
 *
 * 这些文字元素自己没有底色，底由容器决定；容器在这套设计里只有那么几种表面
 * （页面底 / 卡片 / 浮起表面 / 内凹表面 / 输入框 / 两条派生表面）。逐个取最差值 =
 * 无论被嵌进哪块表面都够读。
 */
const SURFACES = [
  "--color-bg",
  "--color-surface",
  "--color-surface-raised",
  "--color-surface-sunken",
  "--color-field",
  "--color-surface-2",
  "--color-surface-3",
];

/** 给定前景色，返回它在所有候选底色上的最差比值。 */
function worstRatio(fg, tokens) {
  let worst = { ratio: Infinity, surface: null };
  for (const surface of SURFACES) {
    const declared = tokens.get(surface);
    assert.ok(declared, `主题里没有定义表面 token ${surface}`);
    const bg = parseColor(declared, tokens);
    assert.ok(bg, `${surface} 的值不是可解析颜色：${declared}`);
    const ratio = contrastRatio(fg, bg);
    if (ratio < worst.ratio) worst = { ratio, surface };
  }
  return worst;
}

// ---------------- 断言 ----------------

for (const { skin, mode, label } of THEMES) {
  const tokens = getThemeTokens(skin, mode);

  for (const { name, where } of TEXT_COLORS) {
    test(`${label}：${name}（${where}）在所有表面上 ≥ 4.5:1`, () => {
      const declared = tokens.get(name);
      assert.ok(declared, `${label} 主题里没有定义 ${name}`);
      const fg = parseColor(declared, tokens);
      assert.ok(fg, `${label} ${name} 的值不是可解析颜色：${declared}`);
      const worst = worstRatio(fg, tokens);
      assert.ok(
        worst.ratio >= 4.5,
        `${label} ${name}（${declared} → ${formatColor(fg)}）在 ${worst.surface} 上只有 ` +
          `${worst.ratio.toFixed(2)}:1 < 4.5:1（WCAG 2.1 §1.4.3 正文下限）`,
      );
    });
  }

  for (const { name, usages } of TEXT_COLORS) {
    for (const selector of usages) {
      test(`${label}：${selector}（${name}）最终生效的颜色在所有表面上 ≥ 4.5:1`, () => {
        const style = getEffectiveStyle(selector, { skin, mode, hover: false });
        const declared = style.color?.value;
        assert.ok(
          declared,
          `级联里找不到 ${selector} 的 color 声明——它可能已改名或删除`,
        );
        const fg = parseColor(declared, tokens);
        assert.ok(fg, `${selector} 的 color（${declared}）解析不出纯色`);
        const worst = worstRatio(fg, tokens);
        assert.ok(
          worst.ratio >= 4.5,
          `${label} ${selector} 最终生效颜色 ${declared}（${formatColor(fg)}）在 ${worst.surface} 上只有 ` +
            `${worst.ratio.toFixed(2)}:1 < 4.5:1（WCAG 2.1 §1.4.3 正文下限）`,
        );
      });
    }
  }
}

// ---------------- 自检：主题矩阵没有退化 ----------------

test("主题矩阵：至少读出 6 套皮肤 × 昼夜（防止生成 CSS 解析退化）", () => {
  assert.ok(SKINS.includes("yuebai"), "默认皮肤 yuebai 必须存在");
  assert.ok(
    THEMES.length >= 12,
    `只读到 ${THEMES.length} 个皮肤/昼夜组合（应为 6 套 × 2 模式）`,
  );
});

// ---------------- 自检：未定义变量审计 = 0（ui-system 自检 #3） ----------------

test("所有皮肤 × 昼夜下，级联里用到的 var(--x) 都有定义", () => {
  const used = listUsedVars();
  const problems = [];
  for (const { skin, mode, label } of THEMES) {
    const tokens = getThemeTokens(skin, mode);
    for (const [name, source] of used) {
      if (!tokens.has(name)) problems.push(`${label}: ${name}（首次出现于 ${source}）`);
    }
  }
  assert.deepEqual(
    problems,
    [],
    `有 ${problems.length} 处未定义 CSS 变量；引用会静默失效、回退到继承色`,
  );
});

// ---------------- 自检：公式与解析器本身对不对 ----------------

test("WCAG 对比度公式：黑/白 = 21、#767676/白 ≈ 4.54（手算 oracle）", () => {
  const ratio = (a, b) => contrastRatio(parseColor(a, new Map()), parseColor(b, new Map()));
  assert.equal(Math.round(ratio("#000000", "#ffffff") * 1000) / 1000, 21);
  assert.equal(Math.round(ratio("#767676", "#ffffff") * 100) / 100, 4.54);
  assert.equal(Math.round(ratio("#ffffff", "#767676") * 100) / 100, 4.54);
});

test("颜色解析：var() 与 color-mix(in srgb, …) 按 CSS 语义展开", () => {
  const tokens = new Map([
    ["--strong", "#ff0000"],
    ["--other", "#0000ff"],
  ]);
  const mixed = parseColor(
    "color-mix(in srgb, var(--strong) 50%, var(--other))",
    tokens,
  );
  assert.ok(mixed, "color-mix 应可解析");
  assert.deepEqual(
    [Math.round(mixed.r), Math.round(mixed.g), Math.round(mixed.b), mixed.a],
    [128, 0, 128, 1],
  );
  const faded = parseColor(
    "color-mix(in srgb, var(--strong) 25%, transparent)",
    tokens,
  );
  assert.ok(faded, "带透明的 color-mix 应可解析");
  assert.equal(Math.round(faded.r), 255);
  assert.equal(Math.round(faded.a * 100), 25);
  assert.equal(parseColor("var(--missing)", tokens), null, "未定义变量不应静默通过");
  const spaced = parseColor("rgb(23 32 28 / 0.45)", new Map());
  assert.deepEqual([spaced.r, spaced.g, spaced.b, spaced.a], [23, 32, 28, 0.45]);
});
