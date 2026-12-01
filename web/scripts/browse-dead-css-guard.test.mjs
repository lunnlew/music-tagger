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
//      CSS 侧按规则头最后一个 compound 精确判定（R295-L1：作用域前缀
//      `.browse-view .bv-card` 也算基础样式，伪类 / :where 变体仍不算）；
//      DOM 侧只认真实 className 属性（R295-L2：改了名、把类名留在注释里骗不过）。
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join, extname } from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";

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
 * 取选择器分段的最后一个 compound：按空白与 `>` / `+` / `~` 组合符切分后的最后一段。
 * `.browse-view .bv-card` → `.bv-card`；`.browse-view > .bv-card:hover` → `.bv-card:hover`。
 */
function lastCompound(part) {
  const pieces = part.trim().split(/[\s>+~]+/).filter(Boolean);
  return pieces[pieces.length - 1] ?? "";
}

/**
 * 判定 .cls 是否存在「基础选择器」：某条规则头按逗号分段后，存在一段的最后一个
 * compound 恰好是裸 `.cls`（R295-L1）。
 *
 * 算基础挂点的写法：裸 `.bv-card`、作用域前缀 `.browse-view .bv-card`、子组合符
 * `.browse-view > .bv-card`、逗号并列里带一段裸写法（`.bv-card , .bv-card:hover`）
 * ——这些写法删掉基础规则后同样塌掉。不算的写法：伪类 / 伪元素 / 复合类变体
 * （`.bv-card:hover`、`.bv-card.solid`、`.bv-card::before`）、`:where(.bv-card)` /
 * `:is(.bv-card)` 包裹、撞名前缀（`.bv-cardx`）——只删基础 `.bv-card {`、留下伪类
 * 规则仍会掩盖回退，守卫必须变红（R289-L1）；`:where` 虽然也是低特异性基础挂点，
 * 但保守起见宁可误红（改用该写法时先更新本守卫），不静默放过。
 */
function hasBaseSelector(selectors, cls) {
  const ref = "." + cls;
  return selectors.some((raw) =>
    raw.split(",").some((part) => lastCompound(part) === ref),
  );
}

/**
 * 收集 TSX 源码里**真实 className 属性**的属性值文本（R295-L2）。
 *
 * 旧断言对整个源文件做裸子串匹配（`view.includes(cls)`）：把
 * `className="bv-card"` 改名、类名只留在注释 / 普通字符串里，守卫照样绿。
 * 这里改用 TypeScript AST 只认 JSX 的 `className` 属性（含 `className={...}`
 * 表达式与模板字符串的原文），行注释 / 块注释 / JSX 注释、普通字符串字面量、
 * 其他属性里出现的类名一律不算——那是装饰，不是皮肤还在的证据。
 */
function classNameAttributeTexts(source) {
  const file = ts.createSourceFile(
    "BrowseView.tsx",
    source,
    ts.ScriptTarget.Latest,
    /* setParentNodes */ false,
    ts.ScriptKind.TSX,
  );
  const out = [];
  const visit = (node) => {
    if (ts.isJsxAttribute(node) && node.name.text === "className" && node.initializer) {
      out.push(node.initializer.getText(file));
    }
    ts.forEachChild(node, visit);
  };
  visit(file);
  return out;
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
  // DOM 侧清单与 MODERN_CLASSES 对齐（旧清单漏了 bv-meta），且只认真实
  // className 属性：改名成 card-v2、把类名留在注释里，都骗不过守卫（R295-L2）。
  const classNames = classNameAttributeTexts(view);
  assert.ok(
    classNames.length > 0,
    "BrowseView.tsx 里应至少能解析出 className 属性（一条都没有说明解析或组件出了问题）",
  );
  for (const cls of MODERN_CLASSES) {
    assert.ok(
      classNames.some((text) => bareRef(cls).test(text)),
      `BrowseView.tsx 的真实 className 属性里必须仍然使用 .${cls}（写在注释 / 普通字符串里不算）`,
    );
  }
});

// ---------------------------------------------------------------------------
// 守卫自身的精度单元用例（R295-L1 / R295-L2）：把上面两条判定的行为钉死。
// 将来有人把 hasBaseSelector 改回裸精确匹配、或把 DOM 侧断言改回裸子串
// 匹配时，这里先红——守卫的误报 / 漏报面不许无声回退。
// ---------------------------------------------------------------------------

test("hasBaseSelector 按最后一个 compound 判定基础选择器（R295-L1）", () => {
  const passCases = [
    [".bv-card"], // 裸写法（browse-view.css 现状）
    [".browse-view .bv-card"], // 作用域前缀：最后一段恰为 .bv-card
    [".bv-card , .bv-card:hover"], // 逗号并列：第一段是裸 .bv-card
    [".browse-view > .bv-card"], // 子组合符
    [".bv-grid\n  .bv-card"], // 换行分段
  ];
  for (const selectors of passCases) {
    assert.ok(
      hasBaseSelector(selectors, "bv-card"),
      `应判定为存在基础选择器：${JSON.stringify(selectors)}`,
    );
  }
  const rejectCases = [
    [".bv-card:hover"], // 伪类变体不算基础规则（R289-L1）
    [".bv-card.solid"], // 复合类不算
    [".bv-card::before"], // 伪元素不算
    [":where(.bv-card)"], // :where 包裹不算（宁可误红）
    [":is(.bv-card)"], // :is 同 :where
    [".bv-cardx"], // 撞名前缀不算
    [".browse-view .bv-card:hover"], // 作用域前缀救不了伪类
    [], // 空规则集
  ];
  for (const selectors of rejectCases) {
    assert.ok(
      !hasBaseSelector(selectors, "bv-card"),
      `不应判定为存在基础选择器：${JSON.stringify(selectors)}`,
    );
  }
  // 与其他类名互不误伤
  assert.ok(!hasBaseSelector([".bv-bar"], "bv-card"));
  assert.ok(hasBaseSelector([".bv-bar"], "bv-bar"));
});

test("classNameAttributeTexts 只认真实 className 属性（R295-L2）", () => {
  const real = [
    '<button className="bv-card" onClick={go}>x</button>',
    '<span className="bv-meta num">x</span>',
    "<span className={`bv-card ${tone}`}>x</span>",
  ].join("\n");
  const texts = classNameAttributeTexts(real);
  assert.ok(texts.some((t) => bareRef("bv-card").test(t)), 'className="bv-card" 应算真实属性');
  assert.ok(
    texts.some((t) => bareRef("bv-meta").test(t)),
    '多类值 className="bv-meta num" 应算真实属性',
  );
  assert.ok(
    texts.some((t) => bareRef("bv-card").test(t) && t.includes("${tone}")),
    "模板字符串 className={`bv-card ${tone}`} 也应算真实属性",
  );
  const ghost = [
    '{/* className="bv-card"：只写在 JSX 注释里 */}',
    'const ghost = "bv-card"; // className="bv-card" 也不算',
    '<div title="bv-card" data-cls="bv-card">x</div>',
  ].join("\n");
  assert.ok(
    !classNameAttributeTexts(ghost).some((t) => bareRef("bv-card").test(t)),
    "注释 / 普通字符串 / 其他属性里的 bv-card 一律不算真实 className",
  );
});
