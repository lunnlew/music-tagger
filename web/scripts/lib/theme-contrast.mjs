// 对比度守卫共用内核：按 main.tsx 的 import 顺序复现级联，解析当前生效的
// 主题令牌（tokens.generated.css 的 6 套皮肤 × 昼夜）与元素最终生效的
// color / background，并按 WCAG 2.1 公式复算对比度。
//
// 为什么是「复算生效值」而不是断言源码文本（testing.md §1）：
// 用户看到的是级联之后的前景/背景色。这里读真实样式表，支持 var()、
// color-mix(in srgb, …)、rgb()/rgba()、!important、特异性与主题/皮肤作用域。
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const WEB = path.join(HERE, "..", "..");
const STYLES = path.join(WEB, "src", "styles");

/** main.tsx 的 import 顺序 = 级联顺序（最后 import 的覆盖前面的）。 */
export const CASCADE = [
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
  "tokens.generated.css",
  "design-system.css",
  "visual-polish.css",
  "unslop.css",
];

export const MODES = ["light", "dark"];
const DEFAULT_SKIN = "yuebai";

// ---------------- 通用文本工具 ----------------

const stripComments = (css) => css.replace(/\/\*[\s\S]*?\*\//g, "");

function findClosing(text, start, open, close) {
  let depth = 0;
  let quote = null;
  for (let i = start; i < text.length; i++) {
    const ch = text[i];
    if (quote) {
      if (ch === "\\") {
        i++;
        continue;
      }
      if (ch === quote) quote = null;
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
      continue;
    }
    if (ch === open) depth++;
    else if (ch === close) {
      depth--;
      if (depth === 0) return i;
    }
  }
  return -1;
}

function splitTopLevel(text, separator) {
  const out = [];
  let paren = 0;
  let bracket = 0;
  let quote = null;
  let cur = "";
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (quote) {
      cur += ch;
      if (ch === "\\") {
        cur += text[++i] ?? "";
        continue;
      }
      if (ch === quote) quote = null;
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
      cur += ch;
      continue;
    }
    if (ch === "(") paren++;
    else if (ch === ")") paren = Math.max(0, paren - 1);
    else if (ch === "[") bracket++;
    else if (ch === "]") bracket = Math.max(0, bracket - 1);
    if (ch === separator && paren === 0 && bracket === 0) {
      out.push(cur);
      cur = "";
    } else cur += ch;
  }
  out.push(cur);
  return out;
}

// ---------------- CSS 解析 ----------------

function parseDeclarations(body) {
  const out = [];
  for (const chunk of splitTopLevel(body, ";")) {
    const part = chunk.trim();
    if (!part) continue;
    const colon = part.indexOf(":");
    if (colon < 0) continue;
    const propRaw = part.slice(0, colon).trim();
    if (!propRaw) continue;
    const prop = propRaw.startsWith("--") ? propRaw : propRaw.toLowerCase();
    let value = part.slice(colon + 1).trim();
    if (!value) continue;
    let important = false;
    const imp = /!\s*important\s*$/i.exec(value);
    if (imp) {
      important = true;
      value = value.slice(0, imp.index).trim();
    }
    out.push({ prop, value, important });
  }
  return out;
}

function parseRulesFrom(css, file, out, counter) {
  let i = 0;
  let buf = "";
  while (i < css.length) {
    const ch = css[i];
    if (ch === "{") {
      const end = findClosing(css, i, "{", "}");
      const prelude = buf.trim();
      buf = "";
      if (end < 0) break;
      const body = css.slice(i + 1, end);
      if (prelude.startsWith("@")) {
        const at = prelude.slice(1).split(/[\s({]/)[0].toLowerCase();
        if (["media", "supports", "layer", "container"].includes(at)) {
          parseRulesFrom(body, file, out, counter);
        }
        // @keyframes / @font-face 等块不参与对比度复算
      } else if (prelude) {
        const decls = parseDeclarations(body);
        for (const rawSel of splitTopLevel(prelude, ",")) {
          const selector = rawSel.trim().replace(/\s+/g, " ");
          if (!selector) continue;
          out.push({
            file,
            selector,
            decls,
            order: counter.n++,
            parsed: parseSelector(selector),
          });
        }
      }
      i = end + 1;
    } else if (ch === ";") {
      // 顶层 @import / @charset 语句
      buf = "";
      i++;
    } else {
      buf += ch;
      i++;
    }
  }
}

function splitSelectorTokens(selector) {
  const out = [];
  let cur = "";
  let paren = 0;
  let bracket = 0;
  let quote = null;
  const flush = () => {
    const t = cur.trim();
    cur = "";
    if (t) out.push(t);
  };
  for (let i = 0; i < selector.length; i++) {
    const ch = selector[i];
    if (quote) {
      cur += ch;
      if (ch === "\\") {
        cur += selector[++i] ?? "";
        continue;
      }
      if (ch === quote) quote = null;
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
      cur += ch;
      continue;
    }
    if (ch === "(") paren++;
    else if (ch === ")") paren = Math.max(0, paren - 1);
    else if (ch === "[") bracket++;
    else if (ch === "]") bracket = Math.max(0, bracket - 1);
    if (paren === 0 && bracket === 0 && (/\s/.test(ch) || ch === ">" || ch === "+" || ch === "~")) {
      flush();
      continue;
    }
    cur += ch;
  }
  flush();
  return out;
}

function parseAttr(content) {
  const m = /^\s*([\w-]+)\s*(?:([~|^$*]?=)\s*(?:"([^"]*)"|'([^']*)'|([^\s\]]+)))?/.exec(content);
  if (!m) return { name: content.trim().toLowerCase(), op: null, value: null };
  return {
    name: m[1].toLowerCase(),
    op: m[2] ?? null,
    value: m[3] ?? m[4] ?? m[5] ?? null,
  };
}

const COMPOUND_CACHE = new Map();

function parseCompound(raw) {
  const cached = COMPOUND_CACHE.get(raw);
  if (cached) return cached;
  const s = raw.trim();
  const c = {
    raw: s,
    tag: null,
    classes: new Set(),
    id: null,
    attrs: [],
    pseudos: [],
    pseudoElement: null,
    not: [],
  };
  let i = 0;
  while (i < s.length) {
    const ch = s[i];
    if (ch === ".") {
      let j = i + 1;
      while (j < s.length && /[\w-]/.test(s[j])) j++;
      if (j > i + 1) c.classes.add(s.slice(i + 1, j));
      i = j;
    } else if (ch === "#") {
      let j = i + 1;
      while (j < s.length && /[\w-]/.test(s[j])) j++;
      if (j > i + 1) c.id = s.slice(i + 1, j);
      i = j;
    } else if (ch === "[") {
      const end = findClosing(s, i, "[", "]");
      c.attrs.push(parseAttr(s.slice(i + 1, end)));
      i = end + 1;
    } else if (ch === ":") {
      if (s[i + 1] === ":") {
        let j = i + 2;
        while (j < s.length && /[\w-]/.test(s[j])) j++;
        c.pseudoElement = s.slice(i + 2, j).toLowerCase();
        i = j;
      } else {
        let j = i + 1;
        while (j < s.length && /[\w-]/.test(s[j])) j++;
        const name = s.slice(i + 1, j).toLowerCase();
        let arg = null;
        if (s[j] === "(") {
          const end = findClosing(s, j, "(", ")");
          arg = s.slice(j + 1, end);
          j = end + 1;
        }
        if (name === "not" && arg != null) c.not.push(parseCompound(arg.trim()));
        else c.pseudos.push({ name, arg });
        i = j;
      }
    } else if (ch === "*") {
      if (!c.tag) c.tag = "*";
      i++;
    } else if (/[\w-]/.test(ch)) {
      let j = i;
      while (j < s.length && /[\w-]/.test(s[j])) j++;
      if (!c.tag) c.tag = s.slice(i, j).toLowerCase();
      i = j;
    } else {
      i++;
    }
  }
  COMPOUND_CACHE.set(raw, c);
  return c;
}

function addSpec(a, b) {
  return [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
}

function compoundSpec(c) {
  let b = c.classes.size + c.attrs.length + c.pseudos.length;
  let cc = (c.tag && c.tag !== "*" ? 1 : 0) + (c.pseudoElement ? 1 : 0);
  let a = c.id ? 1 : 0;
  for (const inner of c.not) {
    const innerSpec = compoundSpec(inner);
    a += innerSpec[0];
    b += innerSpec[1];
    cc += innerSpec[2];
  }
  return [a, b, cc];
}

const SELECTOR_CACHE = new Map();

function parseSelector(selector) {
  const cached = SELECTOR_CACHE.get(selector);
  if (cached) return cached;
  const parts = splitSelectorTokens(selector).map(parseCompound);
  let spec = [0, 0, 0];
  for (const p of parts) spec = addSpec(spec, compoundSpec(p));
  const parsed = { raw: selector, parts, spec };
  SELECTOR_CACHE.set(selector, parsed);
  return parsed;
}

function isRootCompound(c) {
  if (c.id || c.classes.size || c.pseudoElement) return false;
  if (!c.pseudos.every((p) => p.name === "root")) return false;
  if (c.tag && c.tag !== "html" && c.tag !== "*") return false;
  if (!c.attrs.every((a) => a.name === "data-theme" || a.name === "data-skin")) return false;
  const hasRoot =
    c.tag === "html" ||
    c.pseudos.some((p) => p.name === "root") ||
    (c.tag === null && c.attrs.length > 0);
  return hasRoot;
}

function isRootSelector(parsed) {
  return parsed.parts.length > 0 && parsed.parts.every(isRootCompound);
}

function conditionsMatch(parsed, ctx) {
  for (const part of parsed.parts) {
    for (const a of part.attrs) {
      if (a.name === "data-theme" && a.value != null && a.value !== ctx.mode) return false;
      if (a.name === "data-skin" && a.value != null && a.value !== ctx.skin) return false;
    }
  }
  return true;
}

const ALL_RULES = (() => {
  const rules = [];
  const counter = { n: 0 };
  for (const file of CASCADE) {
    const css = stripComments(fs.readFileSync(path.join(STYLES, file), "utf8"));
    parseRulesFrom(css, file, rules, counter);
  }
  return rules;
})();

/** 从生成后的主题 CSS 读皮肤清单（默认皮肤在前）。 */
export function listSkins() {
  const found = [];
  for (const rule of ALL_RULES) {
    for (const part of rule.parsed.parts) {
      for (const a of part.attrs) {
        if (a.name === "data-skin" && a.value && !found.includes(a.value)) found.push(a.value);
      }
    }
  }
  const idx = found.indexOf(DEFAULT_SKIN);
  if (idx > 0) found.splice(idx, 1);
  if (idx !== 0) found.unshift(DEFAULT_SKIN);
  return found;
}

export const SKINS = listSkins();
export const THEMES = SKINS.flatMap((skin) =>
  MODES.map((mode) => ({ skin, mode, label: `${skin}/${mode}` })),
);

function comparePriority(a, b) {
  if (a.important !== b.important) return a.important ? 1 : -1;
  for (let i = 0; i < 3; i++) {
    if (a.spec[i] !== b.spec[i]) return a.spec[i] - b.spec[i];
  }
  if (a.order !== b.order) return a.order - b.order;
  return a.declIndex - b.declIndex;
}

// ---------------- 主题令牌 ----------------

const TOKEN_CACHE = new Map();

/** 取 (皮肤, 昼夜) 下最终生效的自定义属性表（含 tokens.generated.css 的语义别名）。 */
export function getThemeTokens(skin, mode) {
  const key = `${skin}/${mode}`;
  const cached = TOKEN_CACHE.get(key);
  if (cached) return cached;
  const ctx = { skin, mode };
  const candidates = new Map();
  for (const rule of ALL_RULES) {
    if (!isRootSelector(rule.parsed)) continue;
    if (!conditionsMatch(rule.parsed, ctx)) continue;
    let declIndex = 0;
    for (const d of rule.decls) {
      declIndex++;
      if (!d.prop.startsWith("--")) continue;
      const cand = {
        value: d.value,
        important: d.important,
        spec: rule.parsed.spec,
        order: rule.order,
        declIndex,
      };
      const cur = candidates.get(d.prop);
      if (!cur || comparePriority(cand, cur) >= 0) candidates.set(d.prop, cand);
    }
  }
  const tokens = new Map();
  for (const [name, cand] of candidates) tokens.set(name, cand.value);
  TOKEN_CACHE.set(key, tokens);
  return tokens;
}

/** 按 (皮肤, 昼夜) 取全部自定义属性的原始声明，用于未定义变量审计等。 */
export function listDefinedVars(skin, mode) {
  return [...getThemeTokens(skin, mode).keys()];
}

// ---------------- 颜色解析 ----------------

const NAMED_COLORS = {
  white: { r: 255, g: 255, b: 255 },
  black: { r: 0, g: 0, b: 0 },
  transparent: { r: 0, g: 0, b: 0, a: 0 },
};

/** 反复展开 var(--x[, fallback])；遇到未定义且无 fallback 的变量返回 null。 */
export function resolveVars(value, tokens) {
  let out = value;
  for (let depth = 0; depth < 20; depth++) {
    const start = out.indexOf("var(");
    if (start < 0) return out.trim();
    const end = findClosing(out, start + 3, "(", ")");
    if (end < 0) return null;
    const inner = out.slice(start + 4, end);
    const parts = splitTopLevel(inner, ",");
    const name = parts[0].trim();
    const fallback = parts.length > 1 ? parts.slice(1).join(",").trim() : null;
    let replacement;
    if (/^--[\w-]+$/.test(name) && tokens.has(name)) replacement = tokens.get(name);
    else if (fallback !== null) replacement = fallback;
    else return null;
    const resolved = resolveVars(replacement, tokens);
    if (resolved === null) return null;
    out = out.slice(0, start) + resolved + out.slice(end + 1);
  }
  return null;
}

function parseHex(value) {
  const m = /^#([0-9a-f]{3}|[0-9a-f]{4}|[0-9a-f]{6}|[0-9a-f]{8})$/i.exec(value);
  if (!m) return null;
  let h = m[1];
  if (h.length === 3 || h.length === 4) {
    h = h
      .split("")
      .map((c) => c + c)
      .join("");
  }
  const r = parseInt(h.slice(0, 2), 16);
  const g = parseInt(h.slice(2, 4), 16);
  const b = parseInt(h.slice(4, 6), 16);
  const a = h.length === 8 ? parseInt(h.slice(6, 8), 16) / 255 : 1;
  return { r, g, b, a };
}

function parseNumberOrPercent(token, max) {
  const t = token.trim();
  if (t.endsWith("%")) return (Number(t.slice(0, -1)) / 100) * max;
  return Number(t);
}

function parseRgbFunction(value) {
  const m = /^rgba?\((.*)\)$/i.exec(value);
  if (!m) return null;
  const inner = m[1].trim();
  let channels;
  let alpha = 1;
  if (inner.includes(",")) {
    const seg = inner.split(",").map((s) => s.trim());
    if (seg.length < 3) return null;
    channels = seg.slice(0, 3).map((s) => parseNumberOrPercent(s, 255));
    if (seg.length > 3) alpha = parseNumberOrPercent(seg[3], 1);
  } else {
    const [rgbPart, aPart] = inner.split("/");
    channels = rgbPart.trim().split(/\s+/).map((s) => parseNumberOrPercent(s, 255));
    if (aPart !== undefined) alpha = parseNumberOrPercent(aPart, 1);
  }
  if (channels.length !== 3 || channels.some((x) => Number.isNaN(x)) || Number.isNaN(alpha)) return null;
  return { r: channels[0], g: channels[1], b: channels[2], a: alpha };
}

function parseColorMix(value, tokens) {
  const inner = value.slice(value.indexOf("(") + 1, value.lastIndexOf(")"));
  const args = splitTopLevel(inner, ",").map((s) => s.trim());
  if (args.length !== 3 || !/^in\s+srgb$/i.test(args[0])) return null;
  const part = (arg) => {
    let pct = null;
    let colorStr = arg;
    const pm = /^(.*?)\s+([\d.]+)%$/.exec(arg);
    if (pm) {
      pct = Number(pm[2]);
      colorStr = pm[1].trim();
    }
    return { pct, color: parseColor(colorStr, tokens) };
  };
  const a = part(args[1]);
  const b = part(args[2]);
  if (!a.color || !b.color) return null;
  let p1 = a.pct;
  let p2 = b.pct;
  if (p1 === null && p2 === null) {
    p1 = 50;
    p2 = 50;
  } else if (p1 === null) {
    p1 = 100 - p2;
  } else if (p2 === null) {
    p2 = 100 - p1;
  }
  if (p1 < 0 || p2 < 0 || p1 + p2 <= 0) return null;
  const sum = p1 + p2;
  const alphaMul = sum < 100 ? sum / 100 : 1;
  const w1 = p1 / sum;
  const w2 = p2 / sum;
  const alpha = (a.color.a * w1 + b.color.a * w2) * alphaMul;
  if (alpha <= 0) return { r: 0, g: 0, b: 0, a: 0 };
  const mix = (x, y) => (x * a.color.a * w1 + y * b.color.a * w2) / (a.color.a * w1 + b.color.a * w2);
  return {
    r: mix(a.color.r, b.color.r),
    g: mix(a.color.g, b.color.g),
    b: mix(a.color.b, b.color.b),
    a: alpha,
  };
}

/** 解析颜色声明值（支持 hex / rgb / rgba / transparent / var / color-mix(in srgb)）。 */
export function parseColor(value, tokens, depth = 0) {
  if (value == null || depth > 24) return null;
  const substituted = resolveVars(String(value).trim(), tokens);
  if (substituted === null) return null;
  const s = substituted.trim();
  if (!s) return null;
  if (s.startsWith("color-mix(")) return parseColorMix(s, tokens);
  const named = NAMED_COLORS[s.toLowerCase()];
  if (named) return { ...named, a: named.a ?? 1 };
  const hex = parseHex(s);
  if (hex) return hex;
  const rgb = parseRgbFunction(s);
  if (rgb) return rgb;
  return null;
}

/** 解析 linear-gradient(...) 的色标（用于渐变底上的文字对比度）。 */
export function parseGradientStops(value, tokens) {
  const resolved = resolveVars(String(value).trim(), tokens);
  if (resolved === null) return null;
  const m = /^(?:repeating-)?(?:linear|radial)-gradient\(([\s\S]*)\)$/i.exec(resolved.trim());
  if (!m) return null;
  const stops = [];
  for (const rawArg of splitTopLevel(m[1], ",")) {
    const arg = rawArg.trim();
    if (!arg) continue;
    const withoutPosition = arg.replace(/\s+[\d.]+(?:%|px|em|rem)\s*$/i, "");
    const c = parseColor(withoutPosition, tokens);
    if (c) stops.push(c);
  }
  return stops.length ? stops : null;
}

/** 把当前解析后的颜色打印成人能读的形式（报错信息用）。 */
export function formatColor(c) {
  if (!c) return "null";
  const r = Math.round(c.r);
  const g = Math.round(c.g);
  const b = Math.round(c.b);
  if (c.a >= 1) {
    const h = (v) => v.toString(16).padStart(2, "0");
    return `#${h(r)}${h(g)}${h(b)}`;
  }
  return `rgba(${r}, ${g}, ${b}, ${Math.round(c.a * 100) / 100})`;
}

/** 半透明前景合成到背景上（背景可不透明；若背景也有 alpha 则按同一公式合成）。 */
export function compositeOver(fg, bg) {
  const a = fg.a + bg.a * (1 - fg.a);
  if (a <= 0) return { r: 0, g: 0, b: 0, a: 0 };
  return {
    r: (fg.r * fg.a + bg.r * bg.a * (1 - fg.a)) / a,
    g: (fg.g * fg.a + bg.g * bg.a * (1 - fg.a)) / a,
    b: (fg.b * fg.a + bg.b * bg.a * (1 - fg.a)) / a,
    a,
  };
}

function channelToLinear(c8) {
  const c = c8 / 255;
  return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
}

export function relativeLuminance(c) {
  return (
    0.2126 * channelToLinear(c.r) +
    0.7152 * channelToLinear(c.g) +
    0.0722 * channelToLinear(c.b)
  );
}

/** WCAG 2.1 对比度：1.0 – 21.0；背景应不透明（上面会先合成前景）。 */
export function contrastRatio(fg, bg) {
  const opaqueBg = bg.a >= 1 ? bg : compositeOver(bg, { r: 255, g: 255, b: 255, a: 1 });
  const opaqueFg = fg.a >= 1 ? fg : compositeOver(fg, opaqueBg);
  const l1 = relativeLuminance(opaqueFg);
  const l2 = relativeLuminance(opaqueBg);
  const [hi, lo] = l1 > l2 ? [l1, l2] : [l2, l1];
  return (hi + 0.05) / (lo + 0.05);
}

// ---------------- 元素最终生效样式 ----------------

function attrMatches(ruleAttr, targetAttr) {
  if (ruleAttr.op === null) return true;
  const rv = ruleAttr.value;
  const tv = targetAttr.value;
  if (rv === null || tv === null) return false;
  switch (ruleAttr.op) {
    case "=":
      return tv === rv;
    case "~=":
      return tv.split(/\s+/).includes(rv);
    case "|=":
      return tv === rv || tv.startsWith(rv + "-");
    case "^=":
      return tv.startsWith(rv);
    case "$=":
      return tv.endsWith(rv);
    case "*=":
      return tv.includes(rv);
    default:
      return false;
  }
}

function compoundMatches(ruleC, targetC, ctx, isRightmost) {
  if ((ruleC.pseudoElement ?? null) !== (targetC.pseudoElement ?? null)) return false;
  if (ruleC.tag && ruleC.tag !== "*" && ruleC.tag !== targetC.tag) return false;
  if (ruleC.id && ruleC.id !== targetC.id) return false;
  for (const cls of ruleC.classes) {
    if (!targetC.classes.has(cls)) return false;
  }
  for (const a of ruleC.attrs) {
    if (a.name === "data-theme" || a.name === "data-skin") continue;
    const hit = targetC.attrs.find((t) => t.name === a.name && attrMatches(a, t));
    if (!hit) return false;
  }
  for (const p of ruleC.pseudos) {
    if (p.name === "hover") {
      if (!ctx.hover || !isRightmost) return false;
    } else if (targetC.pseudos.some((tp) => tp.name === p.name)) {
      continue;
    } else {
      return false;
    }
  }
  for (const inner of ruleC.not) {
    if (compoundMatches(inner, targetC, ctx, isRightmost)) return false;
  }
  return true;
}

function selectorApplies(parsed, targetElements, ctx) {
  if (!targetElements.length) return false;
  const ruleParts = parsed.parts.filter((p) => !isRootCompound(p));
  if (!ruleParts.length) return false;
  const lastRule = ruleParts.length - 1;
  const lastTarget = targetElements.length - 1;
  if (!compoundMatches(ruleParts[lastRule], targetElements[lastTarget], ctx, true)) return false;
  let ti = lastTarget - 1;
  for (let ri = lastRule - 1; ri >= 0; ri--) {
    let matched = false;
    while (ti >= 0) {
      if (compoundMatches(ruleParts[ri], targetElements[ti], ctx, false)) {
        matched = true;
        ti--;
        break;
      }
      ti--;
    }
    if (!matched) return false;
  }
  return true;
}

const EFFECTIVE_CACHE = new Map();

/**
 * 计算某个选择器对应的元素在 (skin, mode, hover) 下最终生效的 color / background。
 * 返回 { color, background }，每项为 { value, source } 或 null。
 */
export function getEffectiveStyle(targetSelector, ctx) {
  const hover = Boolean(ctx.hover);
  const key = `${ctx.skin}/${ctx.mode}/${hover ? "hover" : "base"}/${targetSelector}`;
  const cached = EFFECTIVE_CACHE.get(key);
  if (cached) return cached;
  const target = parseSelector(targetSelector);
  const elements = target.parts.filter((p) => !isRootCompound(p));
  const fullCtx = { skin: ctx.skin, mode: ctx.mode, hover };
  const best = { color: null, background: null };
  for (const rule of ALL_RULES) {
    if (!conditionsMatch(rule.parsed, fullCtx)) continue;
    if (!selectorApplies(rule.parsed, elements, fullCtx)) continue;
    let declIndex = 0;
    for (const d of rule.decls) {
      declIndex++;
      const kind =
        d.prop === "color" ? "color" : d.prop === "background" || d.prop === "background-color" ? "background" : null;
      if (!kind) continue;
      const cand = {
        value: d.value,
        important: d.important,
        spec: rule.parsed.spec,
        order: rule.order,
        declIndex,
        source: `${rule.file}:${rule.selector}`,
      };
      const cur = best[kind];
      if (!cur || comparePriority(cand, cur) >= 0) best[kind] = cand;
    }
  }
  EFFECTIVE_CACHE.set(key, best);
  return best;
}

/** 级联里出现过的全部选择器（按首次出现顺序去重）。 */
export function listSelectors() {
  const seen = new Set();
  for (const rule of ALL_RULES) seen.add(rule.selector);
  return [...seen];
}

/** 收集整份级联里所有 var(--x) 引用（包含 fallback 内层），用于未定义变量审计。 */
export function listUsedVars() {
  const used = new Map(); // name -> first source
  for (const rule of ALL_RULES) {
    for (const d of rule.decls) {
      const re = /var\(\s*(--[\w-]+)/g;
      let m;
      while ((m = re.exec(d.value)) !== null) {
        if (!used.has(m[1])) used.set(m[1], `${rule.file}: ${rule.selector}`);
      }
    }
  }
  return used;
}
