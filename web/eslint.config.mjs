// ESLint 配置（flat config，ESLint 9+）。
//
// 为什么要有这个文件：
//   本仓库此前一条 lint 都没有，于是每条代码规则都被写成了手写 AST 测试。
//   最极端的例子是 `scripts/to-sorted.test.mjs`：126 KB / 180 个断言，
//   只为表达「别写 `[...arr].sort()`」这一条样式规则。
//   这类测试是 change-detector test：重构时误红、代码坏时不红。
//
// 现在的分工：
//   结构约束 → 这里（lint 规则，有固定的报错格式、豁免机制、可 autofix）
//   行为约束 → `node --test`（单元/集成）+ Playwright（E2E）
//
// 基线：启用本规则时全仓 0 违规（已用 `Select-String '\]\s*\.\s*(sort|reverse)\s*\('` 核对）。
// 因此它是「零容忍」而不是「冻结存量」——不会因为历史代码而被迫加豁免。

import tsParser from "@typescript-eslint/parser";
import reactHooks from "eslint-plugin-react-hooks";

/** 已知返回数组的方法（与旧 `to-sorted` 守卫的判定口径一致）。 */
const ARRAY_RETURNING = new Set([
  "split", "map", "filter", "slice", "concat", "flat", "flatMap",
  "toSorted", "toReversed", "toSpliced", "with",
]);
/** `Object.keys/values/entries` 返回数组；`Map.prototype.*` 返回迭代器，不能混。 */
const OBJECT_ARRAY_METHODS = new Set([
  "keys", "values", "entries", "getOwnPropertyNames", "getOwnPropertySymbols",
]);

/**
 * 判断 spread 的源「是不是数组」。
 *
 * 宁可漏报，不可误报：迭代器（`map.values()`、`matchAll()`、`new Set()`）上的
 * `[...it]` 是**必要转换**，紧跟着的 `.sort()` 只改动这个新数组，没有问题。
 */
function isArrayValue(arg) {
  if (!arg) return false;
  switch (arg.type) {
    case "ArrayExpression":
      return true;
    case "Identifier":
      // 无法静态确定，按数组处理（这正是要抓的 `[...arr].sort()`）
      return true;
    case "MemberExpression":
      return arg.computed || arg.object.type !== "CallExpression";
    case "CallExpression": {
      const callee = arg.callee;
      if (callee.type === "Identifier") return callee.name === "Array";
      if (callee.type === "MemberExpression" && !callee.computed) {
        const method = callee.property.name;
        if (callee.object.type === "Identifier" && callee.object.name === "Object") {
          return OBJECT_ARRAY_METHODS.has(method);
        }
        return ARRAY_RETURNING.has(method);
      }
      return false;
    }
    default:
      // NewExpression（new Set/new Map）、字符串字面量等：spread 是必要的
      return false;
  }
}

/**
 * 禁止 `[...数组].sort()` / `[...数组].reverse()`。
 *
 * 这类写法先复制再排序，通常意味着作者想要「不改原数组」——
 * 那应该直接用 `toSorted()` / `toReversed()`（ES2023，Node 20+ / 现代浏览器均支持）。
 * 保留浅拷贝只是多分配一次，掩盖了「其实可以原地排序」的意图。
 */
const noCopyThenSort = {
  meta: {
    type: "suggestion",
    docs: {
      description:
        "禁止用 [...数组] 浅拷贝后再 .sort()/.reverse()，应改用 toSorted()/toReversed()",
    },
    messages: {
      preferNewMethod:
        "`[...{{src}}].{{method}}(...)` 多了一层浅拷贝。改用 `{{src}}.{{replacement}}(...)`。",
    },
    schema: [],
  },
  create(context) {
    // ESLint 9/10 用 context.sourceCode；旧版用 getSourceCode()
    const source = context.sourceCode ?? context.getSourceCode();
    return {
      CallExpression(node) {
        const callee = node.callee;
        if (callee.type !== "MemberExpression" || callee.computed) return;
        const method = callee.property.name;
        if (method !== "sort" && method !== "reverse") return;

        const receiver = callee.object;
        if (!receiver || receiver.type !== "ArrayExpression") return;
        // 只认「恰好一个 spread 元素」：`[...a, ...b].sort()` 与普通数组字面量都不算
        if (receiver.elements.length !== 1) return;
        const first = receiver.elements[0];
        if (!first || first.type !== "SpreadElement") return;
        if (!isArrayValue(first.argument)) return;

        context.report({
          node: callee,
          messageId: "preferNewMethod",
          data: {
            src: source.getText(first.argument),
            method,
            replacement: method === "sort" ? "toSorted" : "toReversed",
          },
        });
      },
    };
  },
};

/**
 * 禁止在复核语境里用 `t("待确认")`（#494 验收 2）。
 *
 * 为什么是 lint 而不是测试：
 *   这条约束的形状是「某个标识符在某个位置被调用」——结构约束，
 *   按 `docs/automation/testing.md` §2 应交工具，不手写 assert。
 *   手写 AST 测试在这里尤其糟：它要么误红（重构改内联就红），
 *   要么放过同义词（只钉字面量，换成 `待处理` 就不管了）。
 *
 * 口径（`web/src/i18n/terms.ts`）：复核队列里的建议一律叫「待复核」；
 * 「待确认」只留给编码修复的歧义态（两个候选打平）。
 * 因此**只有** `features/encoding/**` 可以用它。
 */
const noAmbiguousTermInReview = {
  meta: {
    type: "problem",
    docs: {
      description:
        '复核语境禁止 t("待确认")，应改用 TERM_SUGGESTION_REVIEW（「待复核」）；「待确认」只用于编码歧义态',
    },
    messages: {
      useCanonical:
        '复核队列的建议叫「{{canonical}}」，不是「{{ambiguous}}」。请用 `t(TERM_SUGGESTION_REVIEW)`；' +
        "只有编码页的歧义态可以用「{{ambiguous}}」。见 web/src/i18n/terms.ts（#494）。",
    },
    schema: [],
  },
  create(context) {
    const CANONICAL = "待复核";
    const AMBIGUOUS = "待确认";
    const filename = (context.filename ?? context.getFilename?.() ?? "").replace(/\\/g, "/");
    // 编码页是歧义态的唯一合法出处
    if (filename.includes("/features/encoding/")) return {};
    return {
      CallExpression(node) {
        const callee = node.callee;
        if (callee.type !== "Identifier" || callee.name !== "t") return;
        const first = node.arguments[0];
        if (!first || first.type !== "Literal" || first.value !== AMBIGUOUS) return;
        context.report({
          node: first,
          messageId: "useCanonical",
          data: { canonical: CANONICAL, ambiguous: AMBIGUOUS },
        });
      },
    };
  },
};

const localPlugin = {
  meta: { name: "local" },
  rules: {
    "no-copy-then-sort": noCopyThenSort,
    "no-ambiguous-term-in-review": noAmbiguousTermInReview,
  },
};

export default [
  {
    ignores: ["dist/**", "node_modules/**", "test-results/**", "coverage/**", ".tmp/**"],
  },
  {
    // 源码里本来就有 `eslint-disable-next-line react-hooks/exhaustive-deps` 注释，
    // 但仓库此前没装 eslint，这些注释一直没有生效对象。装了插件之后它们才成立。
    // exhaustive-deps 暂设 off：它是 warn 级建议，贸然开启会一次性冒出大量既有告警，
    // 与本次目标（把守卫换成 lint）无关。要开它单独做一个 PR。
    linterOptions: { reportUnusedDisableDirectives: "off" },
  },
  {
    files: ["src/**/*.{ts,tsx}"],
    languageOptions: {
      parser: tsParser,
      parserOptions: { ecmaVersion: "latest", sourceType: "module", ecmaFeatures: { jsx: true } },
    },
    plugins: { local: localPlugin, "react-hooks": reactHooks },
    rules: {
      "local/no-copy-then-sort": "error",
      "local/no-ambiguous-term-in-review": "error",
      "react-hooks/rules-of-hooks": "error",
      "react-hooks/exhaustive-deps": "off",
    },
  },
  {
    // e2e 是 Playwright，不是 React。fixtures 里有名为 `use` 的参数，
    // 套上 react-hooks/rules-of-hooks 会误报成「在非组件里调用 Hook」。
    files: ["e2e/**/*.ts"],
    languageOptions: {
      parser: tsParser,
      parserOptions: { ecmaVersion: "latest", sourceType: "module" },
    },
    plugins: { local: localPlugin },
    rules: { "local/no-copy-then-sort": "error" },
  },
  {
    files: ["scripts/**/*.mjs"],
    languageOptions: { ecmaVersion: "latest", sourceType: "module" },
    plugins: { local: localPlugin },
    rules: { "local/no-copy-then-sort": "error" },
  },
];
