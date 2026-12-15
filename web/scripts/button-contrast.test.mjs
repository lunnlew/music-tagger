// 按钮/徽标文字对比度：用 WCAG 2.1 公式复算「实际发货的那份样式表」。
//
// 为什么是这种形状（而不是 e2e 读 getComputedStyle）：
//   CSS 只在浏览器里级联，node:test 里没有布局引擎；而这条验收（#486 验收 1）
//   要的是**用户看到的那一对前景/背景色**是否达到 4.5:1。所以这里按 main.tsx 的
//   import 顺序复现级联（含特异性、!important、[data-theme="dark"] 作用域），把
//   `var(--x)` 与 `color-mix(in srgb, …)` 解析到当前皮肤 × 昼夜的实际色值，
//   再用 WCAG 相对亮度算比值。期望值来源是 WCAG 2.1 §1.4.3（正文 4.5:1），
//   不是「跑一遍看输出」。
//
// 变异感受力：
//   - 把 [data-theme="dark"] .btn-primary:hover 的背景改回 30% 混色 →
//     xuanzhi/dark 只有 3.77:1（本测试红）；
//   - 把 --text-on-danger 改回写死 #FFFFFF → 深色 danger 按钮只有 3.35:1（本测试红）；
//   - 解析器会按特异性取生效规则：若忽略 [data-theme="dark"] 覆盖，也会在深色主题红。
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  THEMES,
  getThemeTokens,
  getEffectiveStyle,
  parseColor,
  formatColor,
  contrastRatio,
} from "./lib/theme-contrast.mjs";

test("WCAG 对比度公式：黑/白 = 21、#767676/白 ≈ 4.54、对称", () => {
  const ratio = (a, b) => contrastRatio(parseColor(a, new Map()), parseColor(b, new Map()));
  const black = parseColor("#000000", new Map());
  const white = parseColor("#ffffff", new Map());
  assert.equal(Math.round(ratio("#000000", "#ffffff") * 1000) / 1000, 21);
  assert.equal(Math.round(ratio("#ffffff", "#000000") * 1000) / 1000, 21);
  // 灰阶 118 是 WCAG 文档里 4.54:1 的经典例子（手算 oracle，不是跑实现读出来的）
  const grey = parseColor("#767676", new Map());
  assert.equal(Math.round(contrastRatio(grey, white) * 100) / 100, 4.54);
  assert.equal(Math.round(contrastRatio(white, grey) * 100) / 100, 4.54);
  assert.equal(black.a, 1);
});

const CASES = [
  { name: "主按钮 .btn-primary", selector: ".btn-primary" },
  { name: "危险按钮 .btn-danger", selector: ".btn-danger" },
  { name: "主色徽标 .badge", selector: ".badge" },
];

for (const { skin, mode, label } of THEMES) {
  const tokens = getThemeTokens(skin, mode);
  for (const { name: caseName, selector } of CASES) {
    test(`${label}：${caseName} 文字对比度 ≥ 4.5:1（含 hover）`, () => {
      const states = [
        ["常态", false],
        ["hover", true],
      ];
      for (const [stateName, hover] of states) {
        const style = getEffectiveStyle(selector, { skin, mode, hover });
        const color = style.color?.value;
        const background = style.background?.value;
        assert.ok(color, `${selector}（${stateName}）没有 color 声明`);
        assert.ok(background, `${selector}（${stateName}）没有 background 声明`);
        const fg = parseColor(color, tokens);
        const bg = parseColor(background, tokens);
        assert.ok(fg, `${selector}（${stateName}）前景色解析失败：${color}`);
        assert.ok(bg, `${selector}（${stateName}）背景色解析失败：${background}`);
        const ratio = contrastRatio(fg, bg);
        assert.ok(
          ratio >= 4.5,
          `${label} ${selector}（${stateName}）对比度 ${ratio.toFixed(2)}:1 < 4.5:1` +
            `（前景 ${color} → ${formatColor(fg)} [${style.color.source}] / ` +
            `背景 ${background} → ${formatColor(bg)} [${style.background.source}]）`,
        );
      }
    });
  }
}
