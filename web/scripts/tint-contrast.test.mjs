// 对比度守卫（#608 / 裁决 #620 选项 1）：
// **同族品牌色压在同族半透明 tint 上**时，文字必须达到 WCAG AA 4.5:1。
//
// 为什么单独一条：既有两条守卫都不覆盖这一组——
//   button-contrast.test.mjs  管「自带纯色底」的按钮/徽标（底 = brand token，字 = ink token）；
//   contrast.test.mjs         管「底来自容器表面」的正文文字（把表面 token 当候选底取最差值）。
// 而 .pill-ok / .badge.wait / .reason 这类元素的底是**同族颜色的半透明 tint**，
// 合成到实际表面之后，原来的 --success / --warning / --danger / --accent
// 在浅色/深色主题都只有 3.2–4.4:1（见 #608 / #729）。
//
// 口径（#608 验收）：这些元素改用 --*-on-tint 支，底色侧继续用原色
// ⇒ 观感只在这些小面积文字上变化，按钮/状态点/进度条不变。
//
// 三条断言，都按「实际合成后的颜色」复算，不断言源码文本：
//   ① token：每族 on-tint 在全部皮肤 × 昼夜里都有定义，且压在本族全部 tint × 全部表面上
//      ≥ 4.5:1（tint 已支持 color-mix(in srgb, …) 与 rgb(r g b / a)）；
//   ② 使用点：级联后「元素自带本族 tint 底」的每个选择器，复算文字 ≥ 4.5:1。
//      不管文字用的是 --*-on-tint 还是别的 token（写死的 rgba 底也一样抓得到）；
//      把任一选择器改回 var(--success) / var(--danger) 等原色，这条就红。
//   ③ 非本族的半透明底（#729）：步骤圆底（--track）与危险选项标题（--tint-danger）。
//      这类元素的底色来自父级或另一条规则，扫描抓不到，故把「选择器 → 底 token」写死。
//      封面占位（白字压主色渐变）同理，由 COVER_GRADIENTS 单独复算。
//
// 变异感受力（实测）：
//   - 把 --danger-on-tint 改回 var(--color-danger)（浅色 #CF222E）⇒ 浅色 danger tint 上
//     只有 3.45–3.96:1，token 与使用点断言一起红；
//   - 把 .pill-busy 的 color 改回 var(--accent) ⇒ 只红那一条；
//   - 删掉某个选择器的规则或 color 声明 ⇒ 下面那张 MUST_COVER 清单把它抓成「消失」；
//   - 把 .cfg-apply.apply-restart 的 color 改回 var(--warn) ⇒ 浅色 warning tint 上 3.19–3.64:1 红。
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  THEMES,
  getThemeTokens,
  getEffectiveStyle,
  parseColor,
  formatColor,
  contrastRatio,
  compositeOver,
  listSelectors,
  parseGradientStops,
} from "./lib/theme-contrast.mjs";

/** 本守卫覆盖的五族；danger 由 #729 补入（#608 当时登记为范围外残余）。 */
const FAMILIES = {
  primary: { onTint: "--color-on-primary-tint", tints: ["--color-primary-tint", "--accent-soft"] },
  accent: { onTint: "--accent-on-tint", tints: ["--tint-accent"] },
  success: { onTint: "--success-on-tint", tints: ["--success-soft", "--tint-success"] },
  warning: { onTint: "--warning-on-tint", tints: ["--warning-soft", "--tint-warning"] },
  danger: { onTint: "--danger-on-tint", tints: ["--danger-soft", "--tint-danger"] },
};

/** #729：**不在同族 tint 家族里**、但同样是半透明底上的文字。
 *  这些选择器在级联后只有 color 声明，底来自父级或另一条规则，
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

/** 封面占位：白字压在父级主色渐变上（子元素自身必须透明，否则会盖住渐变）。 */
const COVER_GRADIENTS = [
  { note: "列表封面首字", parent: ".row-cover", child: ".row-cover-none" },
  { note: "详情封面首字", parent: ".shell-cover-box", child: ".shell-cover-ph" },
];

/** #608 / #729 点名的使用点：规则被删掉、或 color/background 声明丢失时，它们会从复算集合里消失，
 *  所以单独钉一张「必须仍在集合里」的清单（仍按行为口径：选择器必须真的解析出这对颜色）。
 *  说明：`.shell-main .badge.ok` / `.shell-main .badge.wait` 在状态层/打磨层改成透明底
 *  （中性字 / 暖色字），由 contrast.test.mjs 的正文表面断言覆盖；`.shell-cover-ph` 改由
 *  COVER_GRADIENTS 覆盖。 */
const MUST_COVER = [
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
  "--color-bg",
  "--color-surface",
  "--color-surface-raised",
  "--color-surface-sunken",
  "--color-field",
  "--color-surface-2",
  "--color-surface-3",
];

const hoverOf = (selector) => /:hover\b/.test(selector);

function surfaceColors(label, tokens) {
  return SURFACES.map((name) => {
    const raw = tokens.get(name);
    if (raw === undefined) throw new Error(`${label} 没有定义表面 token ${name}`);
    const color = parseColor(raw, tokens);
    if (!color) throw new Error(`${label} 的 ${name} 不是可解析颜色：${raw}`);
    return [name, color];
  });
}

/** 给定前景色 + tint 底，返回它在所有表面合成后的最差比值。 */
function worstOnTint(fg, tint, surfaces) {
  let worst = { ratio: Infinity, surface: null, bg: null };
  for (const [surface, surfaceRgb] of surfaces) {
    const bg = tint.a < 1 ? compositeOver(tint, surfaceRgb) : tint;
    const ratio = contrastRatio(fg, bg);
    if (ratio < worst.ratio) worst = { ratio, surface, bg };
  }
  return worst;
}

const colorSignature = (c) =>
  `${Math.round(c.r)},${Math.round(c.g)},${Math.round(c.b)},${c.a.toFixed(3)}`;

/** 复算所有选择器在当前主题下的「同族 tint 底」使用点。 */
function collectPairs({ skin, mode }, tokens, surfaces) {
  const tintBySignature = new Map();
  for (const [family, { tints }] of Object.entries(FAMILIES)) {
    for (const tintName of tints) {
      const raw = tokens.get(tintName);
      if (raw === undefined) continue;
      const color = parseColor(raw, tokens);
      if (color) tintBySignature.set(colorSignature(color), family);
    }
  }
  const pairs = [];
  for (const selector of SELECTORS) {
    const style = getEffectiveStyle(selector, {
      skin,
      mode,
      hover: hoverOf(selector),
    });
    if (!style.color || !style.background) continue;
    const tint = parseColor(style.background.value, tokens);
    if (!tint) continue;
    const family = tintBySignature.get(colorSignature(tint));
    if (!family) continue;
    const fgRaw = style.color.value;
    const bgRaw = style.background.value;
    const fg = parseColor(fgRaw, tokens);
    if (!fg) {
      pairs.push({
        selector,
        family,
        fgRaw,
        bgRaw,
        ratio: 0,
        surface: "unresolvable",
        bg: tint,
      });
      continue;
    }
    const worst = worstOnTint(fg, tint, surfaces);
    pairs.push({
      selector,
      family,
      fgRaw,
      bgRaw,
      ...worst,
    });
  }
  return pairs;
}

const SELECTORS = listSelectors();
const THEME_DATA = THEMES.map((theme) => {
  const { skin, mode, label } = theme;
  const tokens = getThemeTokens(skin, mode);
  const surfaces = surfaceColors(label, tokens);
  return {
    ...theme,
    label,
    tokens,
    surfaces,
    pairs: collectPairs({ skin, mode }, tokens, surfaces),
  };
});

// ---------------- 断言①：token 取值 ----------------

for (const { label, tokens, surfaces } of THEME_DATA) {
  for (const [family, { onTint, tints }] of Object.entries(FAMILIES)) {
    test(`${label}：${onTint}（${family} 族）压在本族全部 tint 上 ≥ 4.5:1`, () => {
      const declared = tokens.get(onTint);
      assert.ok(declared, `${label} 主题里没有定义 ${onTint}`);
      const fg = parseColor(declared, tokens);
      assert.ok(fg, `${onTint} 的值不是可解析颜色：${declared}`);
      for (const tintName of tints) {
        const tintRaw = tokens.get(tintName);
        assert.ok(tintRaw, `${label} 主题里没有定义 ${tintName}`);
        const tint = parseColor(tintRaw, tokens);
        assert.ok(tint, `${tintName} 的值不是可解析颜色：${tintRaw}`);
        const worst = worstOnTint(fg, tint, surfaces);
        assert.ok(
          worst.ratio >= 4.5,
          `${label} ${onTint}（${declared} → ${formatColor(fg)}）合成在 ${tintName} 上、` +
            `最差表面 ${worst.surface}（${formatColor(worst.bg)}）只有 ` +
            `${worst.ratio.toFixed(2)}:1 < 4.5:1（WCAG 2.1 §1.4.3）`,
        );
      }
    });
  }
}

// ---------------- 断言②：使用点（级联后实际生效的颜色） ----------------

for (const { label, pairs } of THEME_DATA) {
  test(`${label}：找到足够多的「同族 tint 底」使用点（防止解析退化成空转）`, () => {
    assert.ok(
      pairs.length >= 20,
      `${label} 只找到 ${pairs.length} 个使用点，级联解析可能已失效（基线约 50 个）`,
    );
  });

  test(`${label}：每个同族 tint 底上的文字都 ≥ 4.5:1`, () => {
    const bad = pairs
      .filter((p) => p.ratio < 4.5)
      .sort((a, b) => a.ratio - b.ratio);
    assert.deepEqual(
      bad.map(
        (p) =>
          `${p.selector} [${p.fgRaw} on ${p.bgRaw}] ${p.ratio.toFixed(2)}:1 @${p.surface}`,
      ),
      [],
      `${label} 有 ${bad.length} 个选择器压在同族 tint 上不达 4.5:1（应改用 --<族>-on-tint）`,
    );
  });

  test(`${label}：#608 点名的使用点都还在复算集合里（规则被删会红）`, () => {
    const present = new Set(pairs.map((p) => p.selector));
    const missing = MUST_COVER.filter((sel) => !present.has(sel));
    assert.deepEqual(
      missing,
      [],
      `${label} 有 ${missing.length} 个使用点从复算集合里消失（规则或 color/background 声明被删）`,
    );
  });
}

// ---------------- 断言③：非本族的半透明底（#729） ----------------

for (const { skin, mode, label, tokens, surfaces } of THEME_DATA) {
  for (const { note, tint: tintName, selectors } of TINT_TEXT) {
    test(`${label}：${note}的文字压在半透明底上 ≥ 4.5:1`, () => {
      const tintRaw = tokens.get(tintName);
      assert.ok(tintRaw, `${label} 主题里没有定义 ${tintName}`);
      const tint = parseColor(tintRaw, tokens);
      assert.ok(tint, `${tintName} 的值不是可解析颜色：${tintRaw}`);
      for (const sel of selectors) {
        const style = getEffectiveStyle(sel, {
          skin,
          mode,
          hover: hoverOf(sel),
        });
        assert.ok(style.color, `${sel} 在级联后没有 color 声明（规则被删会红）`);
        const fg = parseColor(style.color.value, tokens);
        assert.ok(fg, `${sel} 的 color 解析失败：${style.color.value}`);
        const worst = worstOnTint(fg, tint, surfaces);
        assert.ok(
          worst.ratio >= 4.5,
          `${label} ${sel}（${style.color.value} → ${formatColor(fg)}）压 ${tintName} ` +
            `合成在 ${worst.surface} 上只有 ${worst.ratio.toFixed(2)}:1 < 4.5:1（WCAG 2.1 §1.4.3）`,
        );
      }
    });
  }

  // ---------------- 封面占位：白字压父级主色渐变 ----------------

  for (const { note, parent, child } of COVER_GRADIENTS) {
    test(`${label}：${note}（白字压渐变）≥ 4.5:1`, () => {
      const parentStyle = getEffectiveStyle(parent, { skin, mode, hover: false });
      assert.ok(parentStyle.background, `${parent} 缺少渐变背景声明`);
      const stops = parseGradientStops(parentStyle.background.value, tokens);
      assert.ok(
        stops && stops.length >= 2,
        `${parent} 的背景不是可解析的渐变：${parentStyle.background.value}`,
      );
      const childStyle = getEffectiveStyle(child, { skin, mode, hover: false });
      assert.ok(childStyle.color, `${child} 缺少 color 声明`);
      const fg = parseColor(childStyle.color.value, tokens);
      assert.ok(fg, `${child} 的 color 解析失败：${childStyle.color.value}`);
      const childBg = childStyle.background
        ? parseColor(childStyle.background.value, tokens)
        : null;
      assert.ok(
        !childBg || childBg.a === 0,
        `${child} 自带了不透明底，会盖住父级渐变：${childStyle.background?.value}`,
      );
      for (const stop of stops) {
        const ratio = contrastRatio(fg, stop);
        assert.ok(
          ratio >= 4.5,
          `${label} ${child}（${childStyle.color.value} → ${formatColor(fg)}）在渐变 ` +
            `${formatColor(stop)} 上只有 ${ratio.toFixed(2)}:1 < 4.5:1（WCAG 2.1 §1.4.3）`,
        );
      }
    });
  }
}

// ---------------- 自检：公式与合成本身对不对 ----------------

test("WCAG 对比度公式：黑/白 = 21、#767676/白 ≈ 4.54（手算 oracle）", () => {
  const ratio = (a, b) => contrastRatio(parseColor(a, new Map()), parseColor(b, new Map()));
  assert.equal(Math.round(ratio("#000000", "#ffffff") * 1000) / 1000, 21);
  assert.equal(Math.round(ratio("#767676", "#ffffff") * 100) / 100, 4.54);
});

test("半透明合成：50% 白压在黑上得到中灰", () => {
  const mixed = compositeOver(
    { r: 255, g: 255, b: 255, a: 0.5 },
    { r: 0, g: 0, b: 0, a: 1 },
  );
  assert.deepEqual(
    [Math.round(mixed.r), Math.round(mixed.g), Math.round(mixed.b), mixed.a],
    [128, 128, 128, 1],
  );
});
