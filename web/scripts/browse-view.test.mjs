import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * 曲库「浏览」三视图的特征化测试 + 反模式守卫。
 *
 * R117-L1（Low）：BrowseView 的 placeholder / empty / unit / hint 四组嵌套三元分派，
 * 加上 LibraryPage 的 items / total 两组，是「每加一种浏览视角要改多处」的根源。
 *
 * 这个文件是浏览视图唯一的自动化护栏，钉住四件事：
 *   1. 文案：三视角 × 三语言的 placeholder / empty / unit / hint / title 逐字不变；
 *   2. 结构：每个视角渲染出的 class 名清单与 origin/main 一致（bv-fcount 之类不能被改掉）；
 *   3. items / total 的渲染结果不变；
 *   4. 反模式：浏览视图里不得再出现嵌套三元分派，三视角的数据源必须集中在按 kind 建的表里。
 *
 * 组件是 .tsx，node 直接 import 会 ERR_UNKNOWN_FILE_EXTENSION，
 * 而仓库里没有组件测试框架（无 vitest / jsdom）。所以这里用仓库已声明的
 * typescript 把 .tsx 编译成 CJS 落到 web/.tmp/（已在 .gitignore 里）再渲染，
 * 只用仓库已有的依赖，不引入新依赖。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "browse-view-test");

// i18n 的 getLang() 会读 localStorage；node 里没有，给个最小桩。
globalThis.localStorage = {
  getItem: () => null,
  setItem: () => {},
  removeItem: () => {},
  clear: () => {},
  key: () => null,
  length: 0,
};

/**
 * 把 BrowseView.tsx 编译成 CJS，返回编译产物的路径。
 * 语法错和类型错都要让守卫变红（类型回归本来由 npm run build 的 tsc --noEmit 兜住，
 * 这里让守卫自己也拦一道）。
 */
function compileBrowseView() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const program = ts.createProgram([path.join(SRC, "features", "library", "BrowseView.tsx")], {
    outDir: OUT,
    rootDir: SRC,
    module: ts.ModuleKind.CommonJS,
    target: ts.ScriptTarget.ES2022,
    jsx: ts.JsxEmit.ReactJSX,
    esModuleInterop: true,
    skipLibCheck: true,
    noEmitOnError: false,
    // 与 web/tsconfig.json 对齐：守卫的语义检查不得比 build 的 tsc --noEmit 弱
    strict: true,
    noUnusedLocals: true,
    noUnusedParameters: true,
    noFallthroughCasesInSwitch: true,
    isolatedModules: true,
  });
  const emitted = program.emit();
  const diagnostics = [
    ...program.getSyntacticDiagnostics(),
    ...program.getSemanticDiagnostics(),
    ...emitted.diagnostics,
  ];
  if (diagnostics.length) {
    throw new Error(
      "BrowseView.tsx 编译失败：\n" +
        ts.formatDiagnosticsWithColorAndContext(diagnostics, {
          getCanonicalFileName: (f) => f,
          getCurrentDirectory: () => SRC,
          getNewLine: () => "\n",
        }),
    );
  }
  // web/package.json 是 "type": "module"，编译产物要按 CJS 解释 → 临时目录自带 package.json
  fs.writeFileSync(path.join(OUT, "package.json"), JSON.stringify({ type: "commonjs" }), "utf8");
  return path.join(OUT, "features", "library", "BrowseView.js");
}

const require = createRequire(import.meta.url);
const browseViewModule = require(compileBrowseView());
const { renderToStaticMarkup } = require("react-dom/server");
const { createElement } = require("react");

after(() => {
  fs.rmSync(OUT, { recursive: true, force: true });
});

/** 渲染一次浏览视图，返回真实 HTML。 */
function renderBrowse(kind, { items = [], total = 0, lang = "zh-Hans" } = {}) {
  return renderToStaticMarkup(
    createElement(browseViewModule.BrowseView, {
      kind,
      items,
      total,
      query: "",
      onQuery: () => {},
      onPick: () => {},
      lang,
    }),
  );
}

/** 渲染结果里出现的 class 名（顺序即 DOM 顺序）。 */
function classNames(html) {
  return [...html.matchAll(/class="([^"]*)"/g)].map((m) => m[1]);
}

const KINDS = ["artists", "albums", "folders"];

/** 每个视角渲染一条时的条目（文件夹没有 scraped / coverage）。 */
function oneItem(kind) {
  return kind === "folders"
    ? [{ name: "Rock", count: 12 }]
    : [{ name: "Monarch", count: 3, scraped: 2, coverage: 0.66 }];
}

/**
 * 三种浏览视角 × 三种语言的界面文案（逐字钉死；改这里就等于改界面文案）。
 *
 * zh-Hant 以前与 zh-Hans 逐字相同——不是因为翻译一样，而是**词典里根本没有这几条**，
 * `t()` 查不到就原样返回简体原文（#610 记的就是这个现象，541 处 / 34 个文件）。
 * 词条补齐后这里必须钉繁体，否则「繁体界面露出简体」会再次被测试当成正常。
 */
const COPY = {
  "zh-Hans": {
    artists: {
      title: "按艺术家浏览",
      placeholder: "搜索艺术家",
      empty: "没有匹配的艺术家",
      unit: "位艺术家",
      hint: "点一位艺术家看他的曲目",
    },
    albums: {
      title: "按专辑浏览",
      placeholder: "搜索专辑",
      empty: "没有匹配的专辑",
      unit: "张专辑",
      hint: "点一张专辑看它的曲目",
    },
    folders: {
      title: "按文件夹浏览",
      placeholder: "搜索文件夹",
      empty: "没有匹配的文件夹",
      unit: "个文件夹",
      hint: "点一个文件夹看里面的曲目",
    },
  },
  "zh-Hant": {
    artists: {
      title: "按藝術家瀏覽",
      placeholder: "搜索藝術家",
      empty: "沒有匹配的藝術家",
      unit: "位藝術家",
      hint: "點一位藝術家看他的曲目",
    },
    albums: {
      title: "按專輯瀏覽",
      placeholder: "搜索專輯",
      empty: "沒有匹配的專輯",
      unit: "張專輯",
      hint: "點一張專輯看它的曲目",
    },
    folders: {
      title: "按文件夾瀏覽",
      placeholder: "搜索文件夾",
      empty: "沒有匹配的文件夾",
      unit: "個文件夾",
      hint: "點一個文件夾看裡面的曲目",
    },
  },
  en: {
    artists: {
      title: "Browse by artist",
      placeholder: "Search artists",
      empty: "No matching artists",
      unit: "artists",
      hint: "Click an artist to see their tracks",
    },
    albums: {
      title: "Browse by album",
      placeholder: "Search albums",
      empty: "No matching albums",
      unit: "albums",
      hint: "Click an album to see its tracks",
    },
    folders: {
      title: "Browse by folder",
      placeholder: "Search folders",
      empty: "No matching folders",
      unit: "folders",
      hint: "Click a folder to see its tracks",
    },
  },
};

/**
 * 每个视角渲染出的 class 名清单（DOM 顺序）。
 * 这份清单取自 origin/main 的渲染结果 —— class 名是有活 CSS 的
 * （如 .bv-fcount 见 styles/browse-view.css），改名等于悄悄掉样式，必须钉住。
 */
const CLASSES = {
  artists: {
    empty: [
      "browse-view browse-artists",
      "bv-search",
      "bv-scroll",
      "bv-empty",
      "bv-foot",
      "num",
      "bv-sep",
    ],
    one: [
      "browse-view browse-artists",
      "bv-search",
      "bv-scroll",
      "bv-grid",
      "bv-card",
      "bv-avatar bv-tone-4",
      "bv-name",
      "bv-meta num",
      "bv-dot",
      "bv-bar",
      "bv-foot",
      "num",
      "bv-sep",
    ],
  },
  albums: {
    empty: [
      "browse-view browse-albums",
      "bv-search",
      "bv-scroll",
      "bv-empty",
      "bv-foot",
      "num",
      "bv-sep",
    ],
    one: [
      "browse-view browse-albums",
      "bv-search",
      "bv-scroll",
      "bv-grid",
      "bv-card",
      "bv-cover bv-tone-4",
      "bv-cover-label",
      "bv-name",
      "bv-meta num",
      "bv-dot",
      "bv-bar",
      "bv-foot",
      "num",
      "bv-sep",
    ],
  },
  folders: {
    empty: [
      "browse-view browse-folders",
      "bv-search",
      "bv-scroll",
      "bv-empty",
      "bv-foot",
      "num",
      "bv-sep",
    ],
    one: [
      "browse-view browse-folders",
      "bv-search",
      "bv-scroll",
      "bv-folder-table",
      "bv-folder-row",
      "bv-ficon",
      "bv-fname",
      "bv-fcount num",
      "bv-foot",
      "num",
      "bv-sep",
    ],
  },
};

test("特征化：browseCopy 的三视角 × 三语言文案逐字不变", () => {
  for (const lang of ["zh-Hans", "zh-Hant", "en"]) {
    for (const kind of KINDS) {
      const want = COPY[lang][kind];
      assert.deepEqual(
        browseViewModule.browseCopy(kind, lang),
        want,
        `${lang}/${kind} 的文案映射必须逐字不变（title / placeholder / empty / unit / hint）`,
      );
    }
  }
});

test("特征化：三视角的 placeholder / empty / unit / hint 逐字不变（渲染结果）", () => {
  for (const lang of ["zh-Hans", "zh-Hant", "en"]) {
    for (const kind of KINDS) {
      const want = COPY[lang][kind];
      const html = renderBrowse(kind, { lang, total: 7 });
      assert.ok(
        html.includes(`placeholder="${want.placeholder}"`),
        `${lang}/${kind}：搜索框占位符必须是「${want.placeholder}」`,
      );
      assert.ok(
        html.includes(`aria-label="${want.placeholder}"`),
        `${lang}/${kind}：搜索框 aria-label 必须与占位符一致`,
      );
      assert.ok(
        html.includes(`<b class="num">7</b> ${want.unit}`),
        `${lang}/${kind}：底部计数单位必须是「${want.unit}」`,
      );
      assert.ok(
        html.includes(`<span>${want.hint}</span>`),
        `${lang}/${kind}：底部提示语必须是「${want.hint}」`,
      );
      const emptyHtml = renderBrowse(kind, { lang, items: [], total: 0 });
      assert.ok(
        emptyHtml.includes(`<div class="bv-empty">${want.empty}</div>`),
        `${lang}/${kind}：空态文案必须是「${want.empty}」`,
      );
    }
  }
});

test("特征化：items 与 total 的渲染结果不变", () => {
  const artists = renderBrowse("artists", {
    items: [{ name: "Monarch", count: 3, scraped: 2, coverage: 0.66 }],
    total: 7,
  });
  assert.equal((artists.match(/class="bv-card"/g) || []).length, 1, "艺术家视图按卡片渲染");
  assert.ok(artists.includes('class="bv-avatar'), "艺术家视图用头像格");
  assert.ok(artists.includes("Monarch"), "艺术家视图渲染条目名");
  assert.ok(artists.includes('<b class="num">7</b>'), "底部渲染总条数");

  const albums = renderBrowse("albums", {
    items: [{ name: "An Evening at the Theatre", count: 3, scraped: 2, coverage: 0.66 }],
    total: 7,
  });
  assert.equal((albums.match(/class="bv-card"/g) || []).length, 1, "专辑视图按卡片渲染");
  assert.ok(albums.includes('class="bv-cover'), "专辑视图用封面格");
  assert.ok(albums.includes("An Evening at the Theatre"), "专辑视图渲染条目名");

  const folders = renderBrowse("folders", {
    items: [{ name: "Rock", count: 12 }],
    total: 7,
  });
  assert.equal((folders.match(/class="bv-folder-row"/g) || []).length, 1, "文件夹视图按行渲染");
  assert.ok(folders.includes("Rock"), "文件夹视图渲染条目名");
  assert.ok(!folders.includes("bv-card"), "文件夹视图不渲染卡片");
  assert.ok(!folders.includes("bv-cover"), "文件夹视图不渲染封面");
});

test("特征化：空列表时不渲染任何条目", () => {
  for (const kind of KINDS) {
    const html = renderBrowse(kind, { items: [], total: 0 });
    assert.ok(!html.includes("bv-card"), `${kind}：空列表不得出现卡片`);
    assert.ok(!html.includes("bv-folder-row"), `${kind}：空列表不得出现文件夹行`);
  }
});

test("守卫：每个视角渲染出的 class 名清单与 origin/main 一致", () => {
  for (const kind of KINDS) {
    assert.deepEqual(
      classNames(renderBrowse(kind, { items: [], total: 0 })),
      CLASSES[kind].empty,
      `${kind}（空态）的 class 清单变了 —— class 名是有活 CSS 的，改名等于悄悄掉样式`,
    );
    assert.deepEqual(
      classNames(renderBrowse(kind, { items: oneItem(kind), total: 7 })),
      CLASSES[kind].one,
      `${kind}（有条目）的 class 清单变了 —— class 名是有活 CSS 的，改名等于悄悄掉样式`,
    );
  }
});

// ---------------------------------------------------------------------------
// 反模式守卫：嵌套三元分派（R117-L1）
// ---------------------------------------------------------------------------

/**
 * 用 TypeScript 的 AST 找嵌套三元：某个 ConditionalExpression 的
 * whenTrue / whenFalse 分支里（穿透括号 / as 断言）还有 ConditionalExpression。
 *
 * 覆盖的形态（与 ESLint no-nested-ternary 同口径）：
 *   a ? b : c ? d : e        链式
 *   a ? (b ? c : d) : e      括号 consequent
 *   a ? b : (c ? d : e)      括号 alternate
 *   `${a ? b : c ? d : e}`   模板字面量内
 *
 * 不覆盖：条件里再套条件（cond1 ? x : cond2 ? … 的 cond2 部分不算嵌套）。
 */
function findNestedTernaries(fileName, sourceText) {
  const sf = ts.createSourceFile(fileName, sourceText, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  const unwrap = (node) => {
    let n = node;
    while (
      n &&
      (ts.isParenthesizedExpression(n) ||
        ts.isAsExpression(n) ||
        ts.isNonNullExpression(n) ||
        (ts.isSatisfiesExpression && ts.isSatisfiesExpression(n)))
    ) {
      n = n.expression;
    }
    return n;
  };
  const hits = [];
  const visit = (node) => {
    if (ts.isConditionalExpression(node)) {
      for (const branch of [node.whenTrue, node.whenFalse]) {
        const b = unwrap(branch);
        if (b && ts.isConditionalExpression(b)) {
          hits.push(sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1);
        }
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(sf);
  return hits;
}

/**
 * 去掉注释与字符串/模板字面量的内容（保留长度与换行，行号不变），
 * 只留运算符与标识符。
 */
function stripNoise(src) {
  const out = src.split("");
  const blank = (from, to) => {
    for (let k = from; k < to; k++) if (out[k] !== "\n") out[k] = " ";
  };
  let i = 0;
  while (i < src.length) {
    const c = src[i];
    if (c === "/" && src[i + 1] === "/") {
      let j = i;
      while (j < src.length && src[j] !== "\n") j++;
      blank(i, j);
      i = j;
      continue;
    }
    if (c === "/" && src[i + 1] === "*") {
      let j = i + 2;
      while (j < src.length && !(src[j] === "*" && src[j + 1] === "/")) j++;
      j = Math.min(j + 2, src.length);
      blank(i, j);
      i = j;
      continue;
    }
    if (c === '"' || c === "'" || c === "`") {
      const quote = c;
      let j = i + 1;
      while (j < src.length && src[j] !== quote) {
        if (src[j] === "\\") j++;
        j++;
      }
      j = Math.min(j + 1, src.length);
      blank(i + 1, j - 1);
      i = j;
      continue;
    }
    i++;
  }
  return out.join("");
}

const BROWSE_VIEW_SRC = path.join(SRC, "features", "library", "BrowseView.tsx");
const LIBRARY_PAGE_SRC = path.join(SRC, "features", "library", "LibraryPage.tsx");

test("守卫：浏览视图不得再出现嵌套三元分派", () => {
  const found = [];
  for (const file of [BROWSE_VIEW_SRC, LIBRARY_PAGE_SRC]) {
    const src = fs.readFileSync(file, "utf8");
    for (const line of findNestedTernaries(path.basename(file), src)) {
      found.push(`${path.basename(file)}:${line}`);
    }
  }
  assert.equal(found.length, 0, `出现 ${found.length} 处嵌套三元：${found.join("、")}`);
});

test("守卫：三视角的文案集中在按 kind 建的配置表里", () => {
  // 注释里也有 "albums: { name, count }" 这类字样，先把注释与字符串内容抹掉再找
  const src = stripNoise(fs.readFileSync(BROWSE_VIEW_SRC, "utf8"));
  assert.ok(src.includes("Record<BrowseKind"), "文案表必须是 Record<BrowseKind, ...>，不能按 kind 写三元链");
  for (const kind of KINDS) {
    const at = src.indexOf(`${kind}: {`);
    assert.ok(at >= 0, `配置表里必须有 ${kind} 这一项`);
    const block = src.slice(at, at + 400);
    for (const field of ["title", "placeholder", "empty", "unit", "hint"]) {
      assert.ok(
        new RegExp(`${field}:\\s*t\\("`).test(block),
        `${kind} 的 ${field} 必须由配置表给出`,
      );
    }
  }
});

test("守卫：三视角的 items / total 取自按 kind 建的数据表", () => {
  const src = stripNoise(fs.readFileSync(LIBRARY_PAGE_SRC, "utf8"));
  const at = src.indexOf("browseData");
  assert.ok(at >= 0, "LibraryPage 必须有一张 browseData 表");
  assert.ok(src.includes("Record<BrowseKind"), "browseData 必须是 Record<BrowseKind, ...>");
  for (const kind of KINDS) {
    const query = `${kind}Q`;
    const entry = src.indexOf(`${kind}: {`, at);
    assert.ok(entry >= 0, `browseData 里必须有 ${kind} 这一项`);
    const block = src.slice(entry, entry + 200);
    assert.ok(
      block.includes(`${query}.data?.items`),
      `${kind} 的 items 必须取自 ${query}`,
    );
    assert.ok(
      block.includes(`${query}.data?.total`),
      `${kind} 的 total 必须取自 ${query}`,
    );
  }
});
