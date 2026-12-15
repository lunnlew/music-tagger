#!/usr/bin/env node
/**
 * 设计令牌构建器（DTCG → CSS / TS / Tailwind v4 / 扁平 JSON）+ 对比度闸门。
 *
 * 为什么自己写而不直接装 Style Dictionary：本仓库前端零依赖、构建链只有 vite，
 * 引入 200+ 包的 SD 只为一个转译不划算。这里的输入输出严格按 DTCG（W3C Design Tokens）
 * 规范组织，将来若要换成 style-dictionary，只需替换本文件的 emit* 四个函数，JSON 不用改。
 *
 * 用法：node build.mjs [--check-only]
 * 失败条件：任一对比度组合低于声明阈值 → 退出码 1（可挂到 npm run build / CI）。
 */
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const TOKENS = path.join(HERE, "tokens");
const DIST = path.join(HERE, "dist");
const WEB_STYLES = path.join(HERE, "..", "web", "src", "styles");
const CHECK_ONLY = process.argv.includes("--check-only");

const read = (p) => JSON.parse(fs.readFileSync(p, "utf8"));
const config = read(path.join(TOKENS, "config.json"));
const themes = fs.readdirSync(path.join(TOKENS, "themes")).filter((f) => f.endsWith(".json"))
  .map((f) => ({ id: f.replace(".json", ""), doc: read(path.join(TOKENS, "themes", f)) }))
  .sort((a, b) => { const ia = config.order.indexOf(a.id), ib = config.order.indexOf(b.id); return (ia < 0 ? 99 : ia) - (ib < 0 ? 99 : ib); });
if (themes[0].id !== config.defaultTheme) throw new Error('默认主题不在 order 首位');
const effects = read(path.join(TOKENS, "effects.json"));

/* ---------- 1. 展平 DTCG ---------- */
// 颜色角色形如 { color: { bg: { light: {$value}, dark: {$value} } } }
const roles = Object.keys(themes[0].doc.color);
const resolve = (node) => (node && typeof node === "object" && "$value" in node ? node.$value : node);

const table = {}; // table[themeId][mode][role] = value
for (const { id, doc } of themes) {
  table[id] = { light: {}, dark: {} };
  for (const role of Object.keys(doc.color)) {
    const n = doc.color[role];
    table[id].light[role] = resolve(n.light);
    table[id].dark[role] = resolve(n.dark);
  }
}

const fx = (group) => Object.fromEntries(Object.entries(effects[group]).filter(([k]) => !k.startsWith("$")).map(([k, v]) => [k, v]));
const elev = fx("elevation"), radius = fx("radius"), motion = fx("motion"), mat = fx("material");

/* ---------- 2. 对比度闸门 ---------- */
const hex2rgb = (h) => {
  const s = h.replace("#", "");
  return [0, 2, 4].map((i) => parseInt(s.slice(i, i + 2), 16));
};
const lum = (h) => {
  if (!h.startsWith("#")) return null;
  const [r, g, b] = hex2rgb(h).map((v) => { const c = v / 255; return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4; });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
const cr = (a, b) => { const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p); return (x + 0.05) / (y + 0.05); };

const PAIRS = [
  ["text", "surface", 4.5],
  ["text-muted", "surface", 4.5],
  ["on-primary", "primary", 4.5],
  ["primary", "bg", 3.0],
  ["on-primary-tint", "surface-sunken", 4.5],
  ["text", "bg", 4.5],
];

const problems = [];
const report = [];
for (const { id } of themes)
  for (const mode of ["light", "dark"])
    for (const [fg, bg, need] of PAIRS) {
      const a = table[id][mode][fg], b = table[id][mode][bg];
      if (!a || !b) { problems.push(`${id}/${mode}: 缺 ${!a ? fg : bg}`); continue; }
      if (!a.startsWith("#") || !b.startsWith("#")) continue; // alpha 值跳过（需在浏览器合成后测）
      const v = cr(a, b);
      report.push({ id, mode, pair: `${fg} / ${bg}`, v, need });
      if (v < need) problems.push(`${id}/${mode} ${fg}/${bg} = ${v.toFixed(2)} < ${need}`);
    }

console.log(`对比度闸门：${report.length} 组，最低 ${Math.min(...report.map((r) => r.v)).toFixed(2)}:1`);
if (problems.length) {
  console.error(`✗ ${problems.length} 处不达标：`);
  problems.forEach((p) => console.error("   " + p));
  if (!CHECK_ONLY) process.exit(1);
} else console.log("✓ 全部达标");

if (CHECK_ONLY) process.exit(0);

/* ---------- 3. 输出 CSS ---------- */
const kebab = (s) => s.replace(/[A-Z]/g, (m) => "-" + m.toLowerCase());
const varName = (role) => `--color-${role}`;

let css = `/* 自动生成，勿手改。源：tokens/themes/*.json + tokens/effects.json\n * 重新生成：node build.mjs\n */\n:root {\n  color-scheme: light dark;\n`;
for (const role of roles) css += `  ${varName(role)}: ${table[themes[0].id].light[role]};\n`;
for (const [k, v] of Object.entries(radius)) css += `  --radius-${k}: ${v.$value};\n`;
for (const [k, v] of Object.entries(elev)) css += `  --elevation-${k}: ${v.light.$value};\n`;
for (const [k, v] of Object.entries(motion)) css += `  --duration-${k}: ${v.$value};\n`;
css += `  --ease-standard: cubic-bezier(${effects.easing.standard.$value.join(", ")});\n`;
css += `  --material-glass: ${mat.glass.light.$value};\n  --material-blur: ${mat.blur.$value};\n}\n\n`;

// 深色（默认主题）
css += `:root[data-theme="dark"] {\n`;
for (const role of roles) css += `  ${varName(role)}: ${table[themes[0].id].dark[role]};\n`;
for (const [k, v] of Object.entries(elev)) css += `  --elevation-${k}: ${v.dark.$value};\n`;
css += `  --material-glass: ${mat.glass.dark.$value};\n}\n\n`;

// 其余主题按 data-skin 覆盖
for (const t of themes.slice(1)) {
  css += `:root[data-skin="${t.id}"] {\n`;
  for (const role of roles) css += `  ${varName(role)}: ${table[t.id].light[role]};\n`;
  css += `}\n\n:root[data-skin="${t.id}"][data-theme="dark"] {\n`;
  for (const role of roles) css += `  ${varName(role)}: ${table[t.id].dark[role]};\n`;
  css += `}\n\n`;
}

css += `@media (prefers-reduced-motion: reduce) {\n  :root { --duration-fast: 0ms; --duration-base: 0ms; --duration-slow: 0ms; }\n}\n`;
css += `@supports not (backdrop-filter: blur(1px)) {\n  :root { --material-glass: var(--color-surface); --material-blur: none; }\n}\n`;


/* ---------- 3b. 语义别名（由令牌派生，不新增色值）---------- */
const ALIAS = {
  'color-surface-2': 'color-mix(in srgb, var(--color-primary) 4%, var(--color-surface))',
  'color-surface-3': 'color-mix(in srgb, var(--color-primary) 7%, var(--color-surface))',
  success: 'var(--color-success)', 'success-soft': 'color-mix(in srgb, var(--color-success) 12%, transparent)', 'success-on-tint': 'var(--color-success-on-tint)',
  warning: 'var(--color-warning)', 'warning-soft': 'color-mix(in srgb, var(--color-warning) 14%, transparent)', 'warning-on-tint': 'var(--color-warning-on-tint)',
  danger: 'var(--color-danger)', 'danger-hover': 'color-mix(in srgb, var(--color-danger) 88%, var(--color-text))', 'danger-soft': 'color-mix(in srgb, var(--color-danger) 12%, transparent)', 'danger-on-tint': 'var(--color-danger-on-tint)',
  accent: 'var(--color-primary)', 'accent-soft': 'var(--color-primary-tint)', 'accent-on-tint': 'var(--color-on-primary-tint)',
  hover: 'color-mix(in srgb, var(--color-text) 6%, transparent)', 'hover-strong': 'color-mix(in srgb, var(--color-text) 11%, transparent)',
  // 玻璃只用于「有 backdrop-filter 的容器」（顶栏/侧栏）。浮层（菜单/通知/对话框）必须不透明，
  // 否则下层文字会透上来——旧值 0.82 alpha 在没 blur 的元素上就是半透明。
  glass: 'var(--material-glass)', 'glass-strong': 'var(--color-surface-raised)', 'glass-border': 'color-mix(in srgb, var(--color-line) 72%, transparent)', blur: 'var(--material-blur)',
  'status-bg': 'color-mix(in srgb, var(--color-surface) 88%, transparent)', track: 'color-mix(in srgb, var(--color-text) 12%, transparent)',
  'sb-thumb': 'color-mix(in srgb, var(--color-text) 22%, transparent)', 'sb-thumb-hover': 'color-mix(in srgb, var(--color-text) 38%, transparent)', 'sb-track': 'color-mix(in srgb, var(--color-text) 5%, transparent)',
  'checkbox-bg': 'var(--color-field)', 'checkbox-border': 'var(--color-line-strong)',
  'glow-1': 'color-mix(in srgb, var(--color-primary) 16%, transparent)', 'glow-2': 'color-mix(in srgb, var(--color-primary) 10%, transparent)',
  'cover-ink': 'var(--color-on-primary)', 'text-quiet': 'var(--color-text-soft)', 'text-quiet-2': 'var(--color-text-muted)',
  'text-link': 'var(--color-primary)', 'text-arrow': 'var(--color-text-soft)', 'text-emphasis': 'var(--color-warning)',
  'shadow-primary': '0 2px 6px color-mix(in srgb, var(--color-primary) 24%, transparent)',
  'shadow-2': 'var(--elevation-2)', 'shadow-md': 'var(--elevation-2)',
  'none-ink': 'var(--color-text-muted)', 'none-bg': 'color-mix(in srgb, var(--color-text) 10%, transparent)',
  'line-soft': 'var(--color-line)', 'neutral-soft': 'var(--color-text-soft)',
  dim: 'var(--color-text-soft)', panel: 'var(--color-surface)', fill: 'var(--color-surface-sunken)',
  warn: 'var(--color-warning)', 'warn-bg': 'color-mix(in srgb, var(--color-warning) 14%, transparent)',
  'tint-accent': 'var(--color-primary-tint)', 'tint-success': 'color-mix(in srgb, var(--color-success) 12%, transparent)',
  'tint-warning': 'color-mix(in srgb, var(--color-warning) 14%, transparent)', 'tint-danger': 'color-mix(in srgb, var(--color-danger) 12%, transparent)',
};
css += '\n:root {\n';
for (const [k, v] of Object.entries(ALIAS)) css += `  --${k}: ${v};\n`;
css += '}\n';

/* ---------- 4. 输出 TS ---------- */
const tsThemes = {};
for (const { id } of themes) tsThemes[id] = { light: { ...table[id].light }, dark: { ...table[id].dark } };
const ts = `/* 自动生成，勿手改。源：tokens/themes/*.json */\nexport const themes = ${JSON.stringify(tsThemes, null, 2)} as const;\n
export type ThemeId = keyof typeof themes;
export const defaultThemeId: ThemeId = "${themes[0].id}";
export type ColorRole = keyof (typeof themes)[ThemeId]["light"];
export type Mode = "light" | "dark";

export const elevation = ${JSON.stringify(Object.fromEntries(Object.entries(elev).map(([k, v]) => [k, v.light.$value])), null, 2)} as const;
export const radius = ${JSON.stringify(Object.fromEntries(Object.entries(radius).map(([k, v]) => [k, v.$value])), null, 2)} as const;
export const motion = ${JSON.stringify(Object.fromEntries(Object.entries(motion).map(([k, v]) => [k, v.$value])), null, 2)} as const;
`;

/* ---------- 5. 输出 Tailwind v4 @theme（默认主题浅色） ---------- */
let tw = `/* 自动生成。Tailwind v4：@import "tailwindcss"; @import "./tailwind.tokens.css"; */\n@theme {\n`;
for (const role of roles) tw += `  --color-${role}: ${table[themes[0].id].light[role]};\n`;
for (const [k, v] of Object.entries(radius)) tw += `  --radius-${k}: ${v.$value};\n`;
tw += `}\n`;

/* ---------- 6. 输出扁平 DTCG ---------- */
const flat = { $description: "已解析的多主题令牌（DTCG 扁平结构）", themes: {} };
for (const { id } of themes) {
  flat.themes[id] = { light: {}, dark: {} };
  for (const role of roles) {
    flat.themes[id].light[`color.${role}`] = { $type: "color", $value: table[id].light[role] };
    flat.themes[id].dark[`color.${role}`] = { $type: "color", $value: table[id].dark[role] };
  }
}


/* ---------- 7. 旧变量名桥接层（迁移期用，逐条删） ---------- */
const bridge = { 'bg':'bg','surface':'surface','surface-solid':'surface-raised','surface-2':'surface-sunken','surface-3':'surface-sunken','field':'field','line':'line','line-strong':'line-strong','text':'text','muted':'text-muted','muted-soft':'text-soft','placeholder':'text-muted','primary':'primary','primary-hover':'primary-hover','primary-deep':'primary-active','primary-ink':'on-primary','text-on-primary':'on-primary','primary-soft':'primary-tint','tint-primary':'primary-tint','primary-on-tint':'on-primary-tint','active-bg':'primary','active-ink':'on-primary' };
let bridgeCss = '/* 自动生成：旧 --var 名 → 新令牌。迁移完成后删掉这个文件即可。 */\n/* 选择器必须与旧 tokens.css 的 [data-theme="dark"] 同级，否则深色块会盖住桥接。 */\n:root, :root[data-theme="dark"] {\n';
for (const [oldName, role] of Object.entries(bridge)) bridgeCss += `  --${oldName}: var(--color-${role});\n`;
bridgeCss += '  --shadow-sm: var(--elevation-1);\n  --shadow: var(--elevation-2);\n  --shadow-float: var(--elevation-3);\n';
bridgeCss += '  --r-sm: var(--radius-sm);\n  --r-md: var(--radius-md);\n  --r-lg: var(--radius-lg);\n  --r-pill: var(--radius-full);\n';
bridgeCss += '  --dur: var(--duration-base);\n  --ease: var(--ease-standard);\n}\n';
fs.writeFileSync(path.join(DIST, 'legacy-bridge.css'), bridgeCss);

fs.mkdirSync(DIST, { recursive: true });
fs.writeFileSync(path.join(DIST, "tokens.css"), css);
// web 端直接引用同一份产物，避免 dist/ 与 web/src/styles/ 双份手抄漂移
fs.mkdirSync(WEB_STYLES, { recursive: true });
fs.writeFileSync(path.join(WEB_STYLES, "tokens.generated.css"), css);
fs.writeFileSync(path.join(DIST, "tokens.ts"), ts);
fs.writeFileSync(path.join(DIST, "tailwind.tokens.css"), tw);
fs.writeFileSync(path.join(DIST, "tokens.dtcg.json"), JSON.stringify(flat, null, 2));
fs.writeFileSync(path.join(DIST, "contrast-report.json"), JSON.stringify(report, null, 2));

const kb = (f) => (fs.statSync(path.join(DIST, f)).size / 1024).toFixed(1) + "KB";
console.log(`\n输出 → dist/`);
for (const f of ["tokens.css", "legacy-bridge.css", "tokens.ts", "tailwind.tokens.css", "tokens.dtcg.json", "contrast-report.json"])
  console.log(`  ${f.padEnd(24)} ${kb(f)}`);
console.log(`\n主题 ${themes.length} 套 × 2 模式，共 ${themes.length * roles.length * 2} 个颜色令牌`);
