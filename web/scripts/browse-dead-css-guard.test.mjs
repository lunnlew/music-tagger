// finding R117-L2 (review:web/src/styles/browse-view.css:maintainability:legacy-artist-list-css-now-dead)
//
// PR #117 把曲库浏览页换成 bv-* 卡片化三视图后，旧的 .artist-list / .artist-row /
// .browse-foot 三组样式在全仓再无对应 DOM（grep 只命中 CSS 自身），成为死代码。
// components.css 里那条「浏览视图列表要吃掉剩余高度」特异性补丁注释同样会误导后来者。
//
// 本守卫测试锁住四件事（顺序即重要性）：
//   1) 样式源文件里不再存在这些旧类名的**选择器**（解析 CSS 后按选择器判定，
//      而不是对原文做子串匹配——原文匹配会把注释也算进去，语义不同）。
//   2) 旧类名在样式源文件里连注释都不许残留（R117-L2 明确点名那条补丁注释）。
//   3) 组件源码不再挂这些类名 → 保证删掉的是死样式，而不是还有消费者的活样式。
//   4) 反空洞断言：新的 bv-* 皮肤必须还在（不是把整个浏览视图样式删空才通过）。
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join, extname } from "node:path";
import { fileURLToPath } from "node:url";

const webRoot = fileURLToPath(new URL("..", import.meta.url));
const stylesDir = join(webRoot, "src", "styles");

// 旧浏览视图的死类名：R117-L2 枚举的 screens.css:849-906 + shell.css:557-575
const LEGACY_CLASSES = [
  "artist-list",
  "artist-row",
  "artist-name",
  "artist-count",
  "artist-cov",
  "browse-foot",
];

// 新浏览视图皮肤（PR #117 引入）：必须仍然存在，否则本守卫就变成空断言
const MODERN_CLASSES = ["bv-card", "bv-name", "bv-meta", "bv-foot", "bv-sep"];

function walk(dir, keep) {
  const out = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...walk(p, keep));
    else if (keep(entry.name)) out.push(p);
  }
  return out;
}

function rel(p) {
  return p.slice(webRoot.length).replace(/\\/g, "/");
}

/** CSS 类名匹配：`.artist-list` 不应被 `.artist-listening` 之类误伤。 */
function classRef(cls) {
  return new RegExp("\\." + cls.replace(/[.*+?^${}()|[\]\\]/g, "\\$&") + "(?![\\w-])");
}

/** 裸类名匹配（用于源码/注释文本）。 */
function bareRef(cls) {
  return new RegExp("(?<![\\w-])" + cls.replace(/[.*+?^${}()|[\]\\]/g, "\\$&") + "(?![\\w-])");
}

/**
 * 判定 .cls 是否存在「基础选择器」：即某条规则头（按逗号拆开、压白）恰好是裸
 * `.cls`，例如 `.bv-card {`。只命中 `:hover` / `:active` / `:focus-visible`
 * 等伪类变体不算——那些规则依附于基础样式，基础规则被删掉后伪类规则仍在会掩盖
 * 回退（R289-L1：只删基础 `.bv-card {`、保留三个伪类规则时守卫必须变红）。
 */
function hasBaseSelector(selectors, cls) {
  const ref = "." + cls;
  return selectors.some((raw) =>
    raw.split(",").some((part) => part.trim().replace(/\s+/g, " ") === ref),
  );
}

function stripCssComments(css) {
  return css.replace(/\/\*[\s\S]*?\*\//g, "");
}

/**
 * 从 CSS 文本里抽出所有选择器：逐字符扫描，跟踪每条规则头（`{` 之前的部分）。
 * @media / @supports 里的嵌套规则头同样会被收集；@开头的 at-rule 头本身跳过。
 */
function cssSelectors(css) {
  const text = stripCssComments(css);
  const selectors = [];
  let buf = "";
  for (const ch of text) {
    if (ch === "{") {
      const head = buf.trim();
      if (head && !head.startsWith("@")) selectors.push(head);
      buf = "";
    } else if (ch === "}" || ch === ";") {
      buf = "";
    } else {
      buf += ch;
    }
  }
  return selectors;
}

const styleFiles = walk(stylesDir, (n) => extname(n) === ".css");

test("旧浏览视图选择器已从样式源文件移除（.artist-list / .artist-row / .browse-foot 等）", () => {
  assert.ok(styleFiles.length > 0, "web/src/styles 下应至少有 css 文件");
  const offenders = [];
  for (const file of styleFiles) {
    const css = readFileSync(file, "utf8");
    for (const selector of cssSelectors(css)) {
      for (const cls of LEGACY_CLASSES) {
        if (classRef(cls).test(selector)) {
          offenders.push(`${rel(file)} → ${selector.replace(/\s+/g, " ")}  [含 .${cls}]`);
        }
      }
    }
  }
  assert.deepEqual(
    offenders,
    [],
    "以下选择器在 PR #117 换肤后已无对应 DOM，必须删除：\n" + offenders.join("\n"),
  );
});

test("旧浏览视图类名在样式源文件里连注释都不残留（R117-L2 点名的补丁注释）", () => {
  const offenders = [];
  for (const file of styleFiles) {
    const css = readFileSync(file, "utf8");
    for (const cls of LEGACY_CLASSES) {
      if (bareRef(cls).test(css)) offenders.push(`${rel(file)} → .${cls}`);
    }
  }
  assert.deepEqual(
    offenders,
    [],
    "旧类名仍出现在样式源文件（含注释）中，会误导后来者以为仍在使用：\n" + offenders.join("\n"),
  );
});

test("组件源码不再挂旧浏览视图类名（删的是死样式，不是活样式）", () => {
  const sources = walk(join(webRoot, "src"), (n) => /\.(tsx?|jsx?)$/.test(n));
  assert.ok(sources.length > 0, "web/src 下应至少有 ts/tsx 源文件");
  const offenders = [];
  for (const file of sources) {
    const text = readFileSync(file, "utf8");
    for (const cls of LEGACY_CLASSES) {
      if (bareRef(cls).test(text)) offenders.push(`${rel(file)} → ${cls}`);
    }
  }
  assert.deepEqual(offenders, [], "组件里仍在用旧类名，样式不能删：\n" + offenders.join("\n"));
});

test("新的 bv-* 浏览视图皮肤仍然在（反空洞断言）", () => {
  const css = readFileSync(join(stylesDir, "browse-view.css"), "utf8");
  const selectors = cssSelectors(css);
  for (const cls of MODERN_CLASSES) {
    assert.ok(
      hasBaseSelector(selectors, cls),
      `browse-view.css 必须仍然定义基础选择器 .${cls}（不能只靠 .${cls}:hover 之类的伪类规则），否则本守卫测试就是空断言`,
    );
  }
  const view = readFileSync(
    join(webRoot, "src", "features", "library", "BrowseView.tsx"),
    "utf8",
  );
  for (const cls of ["bv-card", "bv-name", "bv-foot", "bv-sep"]) {
    assert.ok(view.includes(cls), `BrowseView.tsx 必须仍然使用 .${cls}`);
  }
});
