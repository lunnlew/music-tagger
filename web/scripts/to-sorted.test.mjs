import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";

// 遗留模式（legacy:js/copying-array-methods，modern-web-guidance `js`）：先 `[...arr]` 浅拷贝再
// `.sort()` / `.reverse()`（就地改副本），等价语义应使用 copying 方法：
//   `[...arr].sort(fn)`    → `arr.toSorted(fn)`
//   `[...arr].reverse()`   → `arr.toReversed()`（或 `.findLast()` / `.at(-1)` 等直接表达式）
//
// #337：本守卫原先只检查 ReviewPage.tsx 一个文件（见下方保留的单文件用例），其余文件里的同类
// 写法可以静默存在。现在扩成**全树扫描** `web/src/**/*.{ts,tsx}` 与 `web/scripts/*.mjs`。
//
// 判定口径（AST 判定，不是正则匹配——正则分不清代码、字符串、注释，也数不清嵌套括号）：
//   命中 = CallExpression，callee 是 `.sort` / `.reverse`，接收者是**恰好含一个 spread 元素**的
//   数组字面量，且该 spread 的源被判定为「数组值」。
//
//   「数组值」只认可静态判定的形态，其余一律按「未知」放行（宁可漏报，不误报合法 iterable）：
//     - 数组字面量 `[...[1, 2]]`；
//     - 变量 / 参数：**整体类型**是数组（`T[]` / `Array<T>` / `ReadonlyArray<T>`；`|` 联合只有所有
//       分支都是数组才算，见盲区 6），或初始化式本身是数组值；
//     - 函数声明的返回值：返回类型标注、JSDoc `@returns {Array<...>}` / `@returns {...[]}`，
//       或函数体里所有 `return` 表达式都是数组值；
//     - `new Array(...)` / `Array(...)` / `Array.from(...)` / `Array.of(...)`；
//     - 返回数组实例的方法：split / map / filter / slice / concat / flat / flatMap / toSorted /
//       toReversed / toSpliced / with；
//     - `x ?? []` / `x || []`（数组字面量兜底）——**刻意放宽的启发式**，见下方盲区。
//
//   明确**不报**的合法 spread iterable（这些不是数组，拷贝是必要的一步，`js` 指南只反对
//   「为排序/反转多拷一层数组」）：`[...src.matchAll(re)]`、`[...map.values()]`、`[...map.keys()]`、
//   `[...map.entries()]`、`[...new Set(...)]`、`[...new Map(...)]`、`[...gen()]`（无法判定的生成器）、
//   字符串展开、无法解析的标识符。注意 `Object.keys|values|entries(obj)` 返回的是**数组**，
//   不在这个白名单里——它们是真浅拷贝，会被报（按接受者 `Object` 与 `map.values()` 区分）。
//
// 已知盲区（记录在此，避免把守卫当完备证明）：
//   1) 只做**块级作用域**的轻量名称解析（取使用点最近的外层绑定）；不处理 `var` 提升、解构、
//      循环变量泄漏等细节，取不到绑定时按未知放行（方向是漏报）；
//   2) 不做跨文件解析：import 进来的数组常量 / 类型看不到（漏报）；属性访问 `this.rows` /
//      `obj.items` 也不解析（漏报）；
//   3) `x ?? []` 在左值为「非空且非数组」时理论上仍可迭代（例如字符串），会被误报；这是为了
//      抓住 #337 真实回归形态（`getLeadingCommentRanges(...) ?? []`）刻意接受的启发式；
//   4) 只认「单 spread 数组字面量」：`[...a, ...b].sort()`、`const c = [...a]; c.sort()` 不命中；
//   5) 生成的 baseline（`*.gen.ts` / `*.generated.ts` 与 generated 目录）不扫描——它们由 Rust DTO
//      生成、改动会被覆盖，且当前 `src/api/types.gen.ts` 只有类型声明。
//   6) **union 按未知处理**：类型标注先按顶层 `|` 切分，只有所有分支都确定是数组才判数组；任一支
//      不是数组就不判红。所以 `Set<number> | number[]`（`Set` 没有 toSorted，`[...x]` 是必要拷贝）、
//      `T[] | undefined`、`T[] | null` 都放行——方向仍是漏报，不逼开发者给守卫加白名单。
//   7) **接受者只按标识符名判定**：`Object.keys|values|entries(obj)` 被当作「返回数组」（要报），
//      但若该文件里 `Object` 被局部变量 / 参数遮蔽，`.values()` 实际可能返回迭代器 ⇒ 方向是
//      **多报**（把合法展开误报成违规），不是漏报；同理 `Object.getOwnPropertyNames|Symbols`
//      （也返回数组）不在判定名单里 ⇒ 方向是漏报。
//   8) **形态键覆盖「命中 → 最近语句」+ 控制流槽位 + `yield*` 委托**（祖先种类链 + token 序列 +
//      命中内受限产生式处的 `⏎` + `[ctx:…]` + `[yield:…]`，见下方「命中形态」段），但不声称无损。
//      槽位只描述**命中所在函数内**、命中**语句所在**的控制流位置 ⇒ 以下位置**看不到**（标签失真，
//      但**不是** fail-open：祖先链仍能区分它们）：
//        - `if` / `while` 的**条件式**、`for` 的**初始化式**、`for-of` / `for-in` 的 **iterable**、
//          `switch` 的**判别式**里的命中（不在任何「语句体」里 ⇒ 槽位恒为 `bare`）；
//        - 命中在**嵌套函数体**内（箭头函数的块体 / 表达式体、函数表达式体）时，函数**外面**的
//          `if` / 循环 / `try` 不进入槽位（槽位止于函数边界，记为 `bare`）。
//      仍然**看不到**的差异（⇒ 一条登记仍可能同时覆盖两种写法，漏报方向）：
//        - `switch` case 体（`CaseClause` / `CaseBlock` 不是槽位）：case 体与裸语句**同键** ⇒ 一条
//          登记会同时放行两者（**残余 fail-open**，已由用例固化现状）；
//        - `label:` 语句体；
//        - 跨语句控制流（例如命中之前有一条提前 `return` 守卫）；
//        - 函数边界本身（函数体里的裸语句与文件顶层裸语句都记为 `bare`）。
//      `yield* [...x].sort()` 与 `yield [...x].sort()` 已由 `[yield:delegate]` / `[yield:plain]`
//      区分（#407；`*` 落在命中之外，祖先链只能看到 `YieldExpression` 种类）。
//
// 例外登记：`ALLOWLIST` 按「文件 + 命中片段 + 理由（+ 可选形态约束 `form`）」逐条登记，不做整文件
// 跳过；当前为空。
// 登记在**加载时**校验（`validateAllowlist`）：`file` / `snippet` / `reason` 三者都必须非空、非纯空白，
//   - 空 / 纯空白的 `snippet` 会让 `hit.text.includes("")` 恒真 ⇒ 等价于「整文件跳过」，
//     与「逐条登记」的承诺冲突 ⇒ 抛错；
//   - 同一 `(file, snippet, form)` 重复登记 ⇒ 两条理由指向同一处命中，登记失去逐条意义 ⇒ 抛错；
//   - 可选的 `form`（**形态约束**，形态键的子串，如 `[ctx:if-then]` / `[yield:delegate]`）若给出，
//     必须非空、非纯空白 ⇒ 否则抛错。
// **不设片段长度下限**：长度不是「片段唯一性」的有效代理——1 字符片段几乎匹配所有命中，12 字符
// 片段同样可能同时匹配同文件里的多条命中；合法例外可以很短（例如 `[...x]` 确实出现在真实命中
// `[...x].sort()` 里）。唯一性分两级保证：
//   (a) 登记级——重复 / 空 / 纯空白 ⇒ 加载期抛错；
//   (b) 命中级——片段若在本文件里同时覆盖两种以上命中形态 ⇒ 过宽 ⇒ 不放行任何命中（fail-closed，
//       守卫照常上报），并在守卫失败信息里给出诊断（`applyAllowlist`）。
// **「登记两条片段」不是万能的**（R409-M1）：片段只在命中的**首行**里匹配，所以两条**首行文本
//   相同**、分处不同控制流槽位的命中（例如 `if (a) [...x].sort();` 与裸 `[...x].sort();`）会被**同一条**
//   片段同时覆盖 ⇒ 登记一条片段 ⇒ fail-closed；再登记第二条片段也无济于事（两条片段都会同时匹配
//   两条命中）⇒ 只能得到 fail-closed。此时必须用**形态约束**把登记拆开：
//     { file, "…", snippet: "[...x].sort", reason: "…", form: "[ctx:if-then]" }
//     { file: "…", snippet: "[...x].sort", reason: "…", form: "[ctx:bare]" }
//   带 `form` 的登记只作用于形态键包含该约束的命中，且**仍受命中级唯一性约束**：约束后若仍覆盖多种
//   形态，依旧 fail-closed（形态约束不是绕过安全网的后门）。
// **`form` 的匹配面 = 整个形态键**（祖先种类链 + token 序列 + 命中内 `⏎` + `[ctx:…]` + `[yield:…]`）
//   的**子串**匹配，不是只匹配末尾的槽位。由此有两点必须知道：
//     - **可能误配**：命中 token 里若恰好出现 `[ctx:bare]` 这类字面量（例如字符串常量里写了它），
//       形态键里也会出现该子串 ⇒ 约束可能匹配到**非预期**的形态。方向是 fail-closed（匹配更宽 ⇒
//       命中级唯一性会拦下、不放行），但排障时要看诊断里列出的**候选形态键**。
//     - **建议用带方括号的完整分量**（`[ctx:if-then]` / `[yield:delegate]`），不要只写 `ctx:` 这类
//       片段：片段会同时匹配多种形态 ⇒ 过宽 ⇒ fail-closed。
//   `form` **没匹配上任何形态**时会产出诊断（写明文件、片段、`form` 取值与候选形态键），不再是静默
//   no-op（R409r2-L1′）；该文件本身没有任何命中时保持静默（无法区分「登记写错」与「违规已修」）。
// **「命中形态」的口径（R379-M1 / R379-L1 / R386-L1 / R397-L1 / R397-H1 / R397-M1 / #407）**：形态 =
//   命中 → 最近语句的**祖先种类链** + 命中的 **token 序列**（`hit.fullText`：AST token 文本以
//   单空格拼接）+ **控制流槽位** `[ctx:…]` + **yield 委托** `[yield:…]`（只有命中位于 yield 操作数
//   内时才出现）。token 之间的换行 / 缩进在 token 化时消失，所以多行 `[...x]\n  .sort()` 与单行
//   `[...x].sort()` 是**一种**形态（R386-L1）；字面量（字符串 / 模板 / 正则）**内部**的空白仍逐字
//   保留，不会被抹成同一形态。
//   `[ctx:…]` 是命中**所在函数内**的控制流槽位路径（外→内用 `>` 连接）：不在任何「语句体」里的
//   命中（裸语句 / 函数体 / 文件顶层，以及条件式、初始化式、iterable、判别式里的命中）是 `bare`，
//   `if` then 体是 `if-then`，`else` 体是 `if-else`（`else if` 体是 `if-else>if-then`），循环体分别是
//   `for-body` / `for-in-body` / `for-of-body` / `while-body` / `do-body`，`try` / `catch` / `finally`
//   块分别是 `try-block` / `catch-block` / `finally-block`。块透明（`if (a) { hit }` 与 `if (a) hit`
//   同键）；命中在嵌套函数体内时槽位止于该函数边界（`bare`）；`switch` case 体不编码（见盲区 8）。
//   `[yield:…]` 区分 `yield*` 与 `yield`（`*` 是 `YieldExpression` 的 `asteriskToken`，不在命中
//   节点内，祖先链只看得到 `YieldExpression` 种类）；嵌套 yield 从外到内编码委托链
//   （`[yield:delegate>plain]`），单层就是 `[yield:delegate]` / `[yield:plain]`。
//   `⏎` 只出现在命中 token 区间**内部**：
//     - 真实受限产生式**关键字 token**（`return` / `throw` / `break` / `continue` / `yield` /
//       `async`）**之后**的换行（`return`⏎`expr` 返回 undefined vs `return expr` 返回值；
//       `throw`⏎`expr` 直接是语法错误，合法代码里本就不出现，标记无害）；
//     - `async`⏎`function`：这种 ASI 写法里 TS 把 `async` 发成 **`Identifier`**（不是
//       `AsyncKeyword`），而 `async function f(){}`（异步函数）与 `async`⏎`function f(){}`（名字为
//       async 的表达式语句 + 普通函数声明）是两种程序 ⇒ 按「Identifier 文本 `async` + 下一个 token
//       是 `function`」补判（R397-M2）。只认这一种形态：`obj.async(x)` / `obj.async`⏎`(x)` 里
//       `async` 是属性名、换行不改变程序，不插标记（评审 L1）。
//   普通跨行照旧归一（R386-L1 不破）。
//   命中**之外**的差异由祖先种类链与控制流槽位覆盖：
//     - `return [...x].sort()`（ReturnStatement）vs `return`⏎`[...x].sort()`（ExpressionStatement）；
//     - `yield [...x].sort()`（`…>YieldExpression`，产出排序副本）vs `yield`⏎`[...x].sort()`
//       （`ExpressionStatement`，产出 undefined、排序结果被丢，R397-H1）；
//     - `yield* [...x].sort()`（`[yield:delegate]`，逐元素产出）vs `yield [...x].sort()`
//       （`[yield:plain]`，产出整个排序数组，#407）；
//     - `console.log([...x].sort())`（`…>CallExpression`，结果被使用）vs 裸 `[...x].sort()`
//       （结果被丢弃，R397-M1）；
//     - `if (a) [...x].sort();`（`[ctx:if-then]`，条件执行）vs 裸 `[...x].sort();`
//       （`[ctx:bare]`，无条件执行，#407）。
//   链与槽位只取节点种类、不取语句文本，所以 `const a = …` 与 `const b = …`、同一槽位里的不同变量名
//   仍是同一形态。
//   形态键按「祖先种类链 + token 序列 + 命中内 `⏎` + `[ctx:…]` + `[yield:…]`」判定，**不是**「按完整
//   文本判定」，也不是首行 / 方法名 / 命中条数——命中文本（`hit.text`）只是给人看的首行定位信息。
//   片段（`snippet`）只在命中的**首行**（`hit.text`）里匹配——首行是给人看的定位信息，形态判定
//   另有口径。三种退化写法都会击穿或误伤这条安全网，各有用例钉住：
//   - 按**首行**计数：多行链式命中的首行相同（`[...x]\n  .sort(...)` 与 `[...x]\n  .reverse()`
//     都以 `[...x]` 开头）⇒ 形态数恒为 1 ⇒ 过宽登记**静默放行两种形态**、不产生任何诊断；
//   - 按**方法名**计数：同方法、不同写法被当成一种形态 ⇒ 同样被静默放行；
//   - 按**命中条数**计数：同一形态重复出现被误判成过宽 ⇒ 合法登记被拒（方向相反的错）。
//   片段只在首行里匹配 ⇒ 多行命中的片段无法写得比首行更具体，所以形态不同就一定 fail-closed：
//   这是有意的方向（宁可多报一条诊断，也不静默放行）。
// 命中时优先改代码（toSorted / toReversed / findLast），确属误报才登记并写清理由。

const WEB_ROOT = fileURLToPath(new URL("..", import.meta.url));

/** 扫描根（相对 web/）：只扫手写代码与脚本；e2e / 构建产物不在本守卫范围。 */
const SCAN_ROOTS = ["src", "scripts"];
const SCAN_FILE_RE = /\.(ts|tsx|mjs)$/;
/** 跳过目录：依赖、构建产物、覆盖率、生成目录。 */
const SKIPPED_DIRS = new Set([
  "node_modules",
  "dist",
  "build",
  "coverage",
  "generated",
  "__generated__",
]);
/** 跳过生成的 baseline 文件（改动会被生成器覆盖，见头部盲区 5）。 */
const SKIPPED_FILE_RE = /\.(gen|generated)\.(ts|tsx|mjs)$/;

/**
 * 允许保留的例外：`{ file, snippet, reason, form? }`。
 * 命中行的 `file` 完全相同且源码片段包含 `snippet` 时才放行——不做整文件跳过。
 * `form` 是可选的**形态约束**（形态键的子串，常用 `[ctx:…]` / `[yield:…]`）：带 `form` 的登记只
 * 作用于形态键包含该约束的命中，用来区分「同一首行文本、分处不同控制流槽位」的多形态命中
 * （见文件头「例外登记」段与 R409-M1）。
 * @type {Array<{ file: string, snippet: string, reason: string, form?: string }>}
 */
const ALLOWLIST = [];

/**
 * 校验例外登记（加载时对 `ALLOWLIST` 调用；也可对临时构造的登记单测）。
 *
 * 规则（**不做长度下限**，理由见文件头部「例外登记」段）：
 *   - `file` / `snippet` / `reason` 三个字段都必须是非空、非纯空白的字符串；
 *   - 空 / 纯空白的 `snippet` 会让 `hit.text.includes("")` 恒真 ⇒ 等价于「整文件跳过」，
 *     与「逐条登记」的承诺冲突 ⇒ 抛错；
 *   - 同一 `(file, snippet, form)` 不得重复登记：两条理由指向同一处命中，登记失去逐条意义 ⇒ 抛错。
 *     （`form` 参与去重 ⇒ 同一 `file` + `snippet`、形态约束不同的两条登记是合法的，这正是
 *     「同一首行文本的多形态命中」的登记方式。）
 * @param {ReadonlyArray<{ file: string, snippet: string, reason: string, form?: string }>} list
 * @returns {void}
 */
function validateAllowlist(list) {
  const seen = new Map();
  for (const entry of list) {
    if (!entry || typeof entry !== "object") {
      throw new Error(`ALLOWLIST 例外必须是对象：${JSON.stringify(entry)}`);
    }
    for (const field of ["file", "snippet", "reason"]) {
      const value = entry[field];
      if (typeof value !== "string" || value.trim().length === 0) {
        const why =
          field === "snippet"
            ? '空 / 纯空白 snippet ⇒ includes("") 恒真 ⇒ 退化成整文件跳过'
            : `空 / 纯空白 ${field}`;
        throw new Error(
          `ALLOWLIST 例外必须带非空且非纯空白的 ${field}（${why}）：${JSON.stringify(entry)}`,
        );
      }
    }
    if (entry.form !== undefined) {
      if (typeof entry.form !== "string" || entry.form.trim().length === 0) {
        throw new Error(
          `ALLOWLIST 例外的 form 形态约束必须是非空且非纯空白的字符串：${JSON.stringify(entry)}`,
        );
      }
    }
    const key = `${entry.file}\u0000${entry.snippet}\u0000${entry.form ?? ""}`;
    if (seen.has(key)) {
      throw new Error(
        `ALLOWLIST 例外重复登记（同一 file + snippet + form 只能有一条）：` +
          `首次 ${JSON.stringify(seen.get(key))}，重复 ${JSON.stringify(entry)}`,
      );
    }
    seen.set(key, entry);
  }
}

validateAllowlist(ALLOWLIST);

// ---------- 旧单文件守卫（保留）：ReviewPage 高置信排序 ----------

const reviewPageSrc = readFileSync(
  new URL("../src/features/review/ReviewPage.tsx", import.meta.url),
  "utf8",
);

test("high-confidence sort uses toSorted instead of [...list].sort", () => {
  assert.match(
    reviewPageSrc,
    /list\.toSorted\(\(a, b\) => \(pct\(b\.score\) \?\? -1\) - \(pct\(a\.score\) \?\? -1\)\)/,
    "highFirst 排序应使用 list.toSorted(compareFn)",
  );
  assert.doesNotMatch(
    reviewPageSrc,
    /\[\.\.\.list\]\.sort\(/,
    "不得再保留 [...list].sort() 的浅拷贝排序",
  );
});

// ---------- 全树扫描（#337） ----------

const toPosix = (p) => p.split(sep).join("/");

/** 列出全树待扫文件（绝对路径），顺序稳定：目录名、文件名按字典序。 */
function listScanFiles() {
  const files = [];
  const walk = (dir) => {
    const entries = readdirSync(dir, { withFileTypes: true }).sort((a, b) =>
      a.name < b.name ? -1 : a.name > b.name ? 1 : 0,
    );
    for (const entry of entries) {
      const abs = join(dir, entry.name);
      if (entry.isDirectory()) {
        if (!SKIPPED_DIRS.has(entry.name)) walk(abs);
      } else if (
        entry.isFile() &&
        SCAN_FILE_RE.test(entry.name) &&
        !SKIPPED_FILE_RE.test(entry.name)
      ) {
        files.push(abs);
      }
    }
  };
  for (const root of SCAN_ROOTS) walk(join(WEB_ROOT, root));
  return files;
}

/** @param {string} file 相对 web/ 的路径（决定 TypeScript 解析模式） */
function scriptKindFor(file) {
  if (file.endsWith(".tsx")) return ts.ScriptKind.TSX;
  if (file.endsWith(".ts")) return ts.ScriptKind.TS;
  return ts.ScriptKind.JS;
}

/**
 * 把类型文本按**顶层** `|` 切成各分支，并记录每个分支里是否出现**顶层**空方括号 `[]`（数组后缀）。
 * `<...>` / `(...)` / `[...]` / `{...}` 内部与字符串字面量里的 `|`、`[]` 不参与切分/判定，
 * 所以 `Array<string | number>`、`Map<string, number[]>` 不会被当成数组。
 * 箭头函数的 `=>` 是**不可分**的两个字符（其中的 `>` 不是泛型右括号），否则
 * `Array<() => string | number>` 的 `|` 会被提前当成顶层 union（纯数组被漏判），
 * `Map<string, () => number[]>` 的 `[]` 会被提前当成顶层数组后缀（合法 spread 被误报）。
 * @param {string} text
 * @returns {Array<{ text: string, arraySuffix: boolean }>}
 */
function splitTypeBranches(text) {
  const branches = [];
  let current = "";
  let arraySuffix = false;
  let depth = 0;
  const flush = () => {
    const trimmed = current.trim();
    if (trimmed) branches.push({ text: trimmed, arraySuffix });
    current = "";
    arraySuffix = false;
  };
  for (let i = 0; i < text.length; i += 1) {
    const ch = text[i];
    if (ch === '"' || ch === "'" || ch === "`") {
      let end = i + 1;
      while (end < text.length && text[end] !== ch) end += 1;
      current += text.slice(i, end + 1);
      i = end;
      continue;
    }
    // `=>` 整体吞掉：它的 `>` 不能参与括号深度记账（R369-L1）。
    if (ch === "=" && text[i + 1] === ">") {
      current += "=>";
      i += 1;
      continue;
    }
    if (depth === 0 && ch === "|") {
      flush();
      continue;
    }
    if (depth === 0 && ch === "[" && text[i + 1] === "]") {
      arraySuffix = true;
      current += "[]";
      i += 1;
      continue;
    }
    if (ch === "<" || ch === "(" || ch === "[" || ch === "{") depth += 1;
    else if (ch === ">" || ch === ")" || ch === "]" || ch === "}") depth = Math.max(0, depth - 1);
    current += ch;
  }
  flush();
  return branches;
}

/** 单支类型（不含顶层 union）是否数组：顶层空的 `[]`，或 `Array<T>` / `ReadonlyArray<T>`。 */
const isArrayTypeText = (branch) =>
  branch.arraySuffix || /^(readonly\s+)?(Readonly)?Array\s*</.test(branch.text);

/** 单支类型判定：`array` / `not-array` / `null`（未知）。 */
function singleTypeVerdict(branch) {
  if (isArrayTypeText(branch)) return "array";
  const text = branch.text;
  if (/^(string|number|boolean|bigint|symbol|undefined|null|void|never)\b/.test(text)) {
    return "not-array";
  }
  if (
    /\b(Readonly)?(Map|Set)\s*</.test(text) ||
    /^(Iterable|Iterator|IterableIterator|Generator|AsyncIterable|AsyncIterator)\b/.test(text)
  ) {
    return "not-array";
  }
  return null;
}

/**
 * 类型标注判定：`"array"` / `"not-array"` / `null`（未知）。
 * 判 `array` 要求**整体类型**确定是数组：先按顶层 `|` 切分，所有分支都是数组才算数组；
 * 任一支不是数组就不判数组（`null` 未知或 `not-array`），union 整体按未知处理（盲区 6）。
 * `not-array` 只覆盖能确认不是数组的基础类型与 Map/Set/迭代器——它们展开后排序是合法的。
 * @param {string | null | undefined} typeText
 * @returns {"array" | "not-array" | null}
 */
function typeVerdictOf(typeText) {
  if (!typeText) return null;
  const branches = splitTypeBranches(typeText.replace(/\s+/g, " "));
  if (branches.length === 0) return null;
  if (branches.length === 1) return singleTypeVerdict(branches[0]);
  const verdicts = branches.map(singleTypeVerdict);
  if (verdicts.every((verdict) => verdict === "array")) return "array";
  if (verdicts.every((verdict) => verdict === "not-array")) return "not-array";
  return null;
}

/** 实例方法里返回**数组**的那些（用于 `[...x.split(",")]` 这类可判定形态）。 */
const ARRAY_RETURNING_METHODS = new Set([
  "split",
  "map",
  "filter",
  "slice",
  "concat",
  "flat",
  "flatMap",
  "toSorted",
  "toReversed",
  "toSpliced",
  "with",
]);

/** 实例方法里返回**迭代器**的那些（展开后排序是合法用法，不报）。 */
const ITERATOR_RETURNING_METHODS = new Set([
  "matchAll",
  "values",
  "keys",
  "entries",
]);

const pushTo = (map, key, value) => {
  const list = map.get(key);
  if (list) list.push(value);
  else map.set(key, [value]);
};

const isFunctionLike = (node) =>
  ts.isFunctionDeclaration(node) ||
  ts.isFunctionExpression(node) ||
  ts.isArrowFunction(node) ||
  ts.isMethodDeclaration(node) ||
  ts.isConstructorDeclaration(node) ||
  ts.isGetAccessorDeclaration(node) ||
  ts.isSetAccessorDeclaration(node);

/**
 * 声明绑定的作用域节点：变量 → 最近的 Block / SourceFile / ModuleBlock / CaseBlock；
 * 参数 → 最近的函数节点。是块级作用域的**近似**（不处理 var 提升 / 解构 / 循环变量泄漏，盲区 1）。
 */
function bindingScopeOf(decl) {
  for (let node = decl.parent; node; node = node.parent) {
    if (ts.isParameter(decl)) {
      if (isFunctionLike(node)) return node;
    } else if (
      ts.isBlock(node) ||
      ts.isSourceFile(node) ||
      ts.isModuleBlock(node) ||
      ts.isCaseBlock(node)
    ) {
      return node;
    }
  }
  return decl.getSourceFile();
}

/** 收集文件内的变量 / 参数 / 函数声明，供「数组值」判定做轻量名称解析。 */
function buildContext(sf) {
  const scopes = new Map(); // 作用域节点 -> (名字 -> 声明列表)
  const funcs = new Map();
  const register = (decl) => {
    const scope = bindingScopeOf(decl);
    let byName = scopes.get(scope);
    if (!byName) {
      byName = new Map();
      scopes.set(scope, byName);
    }
    pushTo(byName, decl.name.text, decl);
  };
  const walk = (node) => {
    if (ts.isVariableDeclaration(node) && ts.isIdentifier(node.name)) {
      register(node);
    } else if (ts.isParameter(node) && ts.isIdentifier(node.name)) {
      register(node);
    }
    if (
      (ts.isFunctionDeclaration(node) ||
        ts.isMethodDeclaration(node) ||
        ts.isFunctionExpression(node) ||
        ts.isArrowFunction(node)) &&
      node.name &&
      ts.isIdentifier(node.name)
    ) {
      pushTo(funcs, node.name.text, node);
    }
    ts.forEachChild(node, walk);
  };
  walk(sf);
  return { sf, scopes, funcs, memo: new Map() };
}

/**
 * 表达式是否为「数组值」。
 * @returns {"array" | "not-array" | "unknown"}
 */
function classifyExpression(node, ctx, seen) {
  if (!node) return "unknown";
  if (ts.isArrayLiteralExpression(node)) return "array";
  if (
    ts.isParenthesizedExpression(node) ||
    ts.isAsExpression(node) ||
    ts.isTypeAssertionExpression(node) ||
    ts.isNonNullExpression(node) ||
    ts.isSatisfiesExpression(node)
  ) {
    const typeText = node.type ? node.type.getText(ctx.sf) : null;
    const verdict = typeVerdictOf(typeText);
    if (verdict) return verdict;
    return classifyExpression(node.expression, ctx, seen);
  }
  if (ts.isNewExpression(node)) {
    const callee = node.expression;
    if (ts.isIdentifier(callee) && callee.text === "Array") return "array";
    if (
      ts.isIdentifier(callee) &&
      (callee.text === "Set" ||
        callee.text === "Map" ||
        callee.text === "WeakSet" ||
        callee.text === "WeakMap")
    ) {
      return "not-array";
    }
    return "unknown";
  }
  if (ts.isCallExpression(node)) return classifyCall(node, ctx, seen);
  if (ts.isBinaryExpression(node)) {
    const operator = node.operatorToken.kind;
    if (
      operator === ts.SyntaxKind.QuestionQuestionToken ||
      operator === ts.SyntaxKind.BarBarToken
    ) {
      const right = classifyExpression(node.right, ctx, seen);
      if (right !== "array") return right === "not-array" ? "not-array" : "unknown";
      const left = classifyExpression(node.left, ctx, seen);
      // `x ?? []` / `x || []`：右侧数组字面量兜底。左值未知时按数组处理（头部盲区 3）；
      // 左值已知非数组时不报——它可能是非空非数组值。
      return left === "not-array" ? "not-array" : "array";
    }
    return "unknown";
  }
  if (
    ts.isStringLiteral(node) ||
    ts.isNoSubstitutionTemplateLiteral(node) ||
    ts.isTemplateExpression(node) ||
    ts.isNumericLiteral(node) ||
    ts.isBigIntLiteral(node) ||
    ts.isRegularExpressionLiteral(node)
  ) {
    return "not-array";
  }
  if (
    node.kind === ts.SyntaxKind.TrueKeyword ||
    node.kind === ts.SyntaxKind.FalseKeyword
  ) {
    return "not-array";
  }
  if (ts.isIdentifier(node)) return classifyIdentifierValue(node, ctx, seen);
  if (ts.isArrowFunction(node) || ts.isFunctionExpression(node)) {
    return classifyFunctionReturn(node, ctx, seen);
  }
  return "unknown";
}

/** 调用表达式：只认 `Array.from/of`、数组返回方法、以及能判定返回数组的本地函数。 */
function classifyCall(node, ctx, seen) {
  const callee = node.expression;
  if (ts.isIdentifier(callee)) {
    if (callee.text === "Array") return "array";
    const decls = ctx.funcs.get(callee.text) ?? [];
    if (decls.length === 0) return "unknown";
    const verdicts = decls.map((decl) => classifyFunctionReturn(decl, ctx, seen));
    return verdicts.length > 0 && verdicts.every((verdict) => verdict === "array")
      ? "array"
      : "unknown";
  }
  if (ts.isPropertyAccessExpression(callee)) {
    const method = callee.name.text;
    if (
      ts.isIdentifier(callee.expression) &&
      callee.expression.text === "Array" &&
      (method === "from" || method === "of")
    ) {
      return "array";
    }
    // 同名方法看接受者：`Object.keys|values|entries(obj)` 返回**数组**（真浅拷贝，要报），
    // 而 `map.values()` / `map.keys()` / `map.entries()` 返回迭代器（合法展开，不报）。
    if (
      ts.isIdentifier(callee.expression) &&
      callee.expression.text === "Object" &&
      (method === "keys" || method === "values" || method === "entries")
    ) {
      return "array";
    }
    if (ARRAY_RETURNING_METHODS.has(method)) return "array";
    if (ITERATOR_RETURNING_METHODS.has(method)) return "not-array";
    return "unknown";
  }
  return "unknown";
}

/** 从使用点向外找**最近**的同名绑定；取不到就按未知（盲区 1）。 */
function lookupBindings(name, useNode, ctx) {
  for (let node = useNode; node; node = node.parent) {
    const decls = ctx.scopes.get(node)?.get(name);
    if (decls) return decls;
  }
  return [];
}

/** 标识符的值：最近绑定里的所有同名声明都是数组才算数组。 */
function classifyIdentifierValue(useNode, ctx, seen) {
  const name = useNode.text;
  const decls = lookupBindings(name, useNode, ctx);
  if (decls.length === 0 || seen.has(name)) return "unknown";
  seen.add(name);
  try {
    const verdicts = decls.map((decl) => classifyDeclaration(decl, ctx, seen));
    return verdicts.length > 0 && verdicts.every((verdict) => verdict === "array")
      ? "array"
      : "unknown";
  } finally {
    seen.delete(name);
  }
}

/** 变量 / 参数声明：类型标注优先，其次初始化式。 */
function classifyDeclaration(decl, ctx, seen) {
  if (decl.type) {
    const verdict = typeVerdictOf(decl.type.getText(ctx.sf));
    if (verdict) return verdict;
  }
  if (decl.initializer) return classifyExpression(decl.initializer, ctx, seen);
  return "unknown";
}

/** 函数返回值：返回类型 / JSDoc `@returns` / 函数体所有 return 都是数组。 */
function classifyFunctionReturn(fn, ctx, seen) {
  const cached = ctx.memo.get(fn);
  if (cached) return cached;
  if (seen.has(fn)) return "unknown";
  seen.add(fn);
  try {
    const fromType = fn.type ? typeVerdictOf(fn.type.getText(ctx.sf)) : null;
    const verdict =
      fromType ?? jsdocReturnVerdict(fn) ?? classifyBodyReturns(fn, ctx, seen) ?? "unknown";
    ctx.memo.set(fn, verdict);
    return verdict;
  } finally {
    seen.delete(fn);
  }
}

/** JSDoc `@returns {Array<...>}` / `@returns {...[]}` 判定（`literalSpansOf` 就是这种形态）。 */
function jsdocReturnVerdict(fn) {
  for (const tag of ts.getJSDocTags(fn)) {
    const name = tag.tagName.text;
    if (name !== "returns" && name !== "return") continue;
    const match = tag.getText().match(/@returns?\s*\{([\s\S]*?)\}/);
    const verdict = typeVerdictOf(match?.[1]);
    if (verdict) return verdict;
  }
  return null;
}

/** 函数体（不含嵌套函数）里所有 return 表达式都同向时才下结论。 */
function classifyBodyReturns(fn, ctx, seen) {
  if (!fn.body) return null;
  const returned = [];
  const walk = (node) => {
    if (node !== fn.body) {
      if (
        ts.isFunctionDeclaration(node) ||
        ts.isFunctionExpression(node) ||
        ts.isArrowFunction(node) ||
        ts.isMethodDeclaration(node)
      ) {
        return;
      }
    }
    if (ts.isReturnStatement(node) && node.expression) {
      returned.push(node.expression);
    }
    ts.forEachChild(node, walk);
  };
  walk(fn.body);
  if (returned.length === 0) return null;
  const verdicts = returned.map((expr) => classifyExpression(expr, ctx, seen));
  if (verdicts.every((verdict) => verdict === "array")) return "array";
  if (verdicts.every((verdict) => verdict === "not-array")) return "not-array";
  return null;
}

/**
 * 命中的「形态键」：命中 → 最近语句的**祖先种类链** + 命中的 **AST token 序列**（token 之间单
 * 空格），并在命中 token 区间**内部**、真实受限产生式关键字之后的换行处插入标记 token `⏎`。
 *
 * 为什么不是 `callText.replace(/\s+/g, " ")`：`\s+` 只压缩**已有**空白串，跨行处不会补空格
 * （`[...x]\n  .sort()` ⇒ `"[...x] .sort()"`，单行 `[...x].sort()` ⇒ `"[...x].sort()"`）⇒
 * 同一逻辑形态被算成两种 ⇒ 合法登记被 fail-closed（R386-L1，方向是误拒）。
 * 为什么不直接 `replace(/\s+/g, "")` 或裸 `ts.createScanner`：
 *   - 去掉**所有**空白会连字面量内部的空白一起吃掉（`"en US"` 与 `"enUS"`、`/a b/` 与 `/ab/`
 *     归一成同一形态）⇒ 过宽登记会静默放行两种写法，方向变成 fail open；
 *   - 裸 scanner 脱离解析器上下文会把正则字面量在 `/` 处当运算符扫，模板中间段也会被切错
 *     （见 group-proposals-doc.test.mjs 的 R296-H1 注记）。
 * 按 AST token 取文本则两者兼顾：token 间的 trivia（换行 / 缩进）消失，token 文本（字符串 /
 * 模板 / 正则字面量的原文）逐字保留。`[`, `...`, `x`, `]`, `.`, `sort`, `(` … 的序列在单行与
 * 多行下相同 ⇒ 同一形态。
 *
 * 下面四个补充都只会让形态键**更细**，不会把两种不同写法合并，所以不会引入新的 fail-open：
 *   1) `⏎`（R397-L1 / R397-M2）：命中 token 区间**内部**的 ASI 边界——真实受限产生式关键字
 *      （`ReturnKeyword` / `ThrowKeyword` / `BreakKeyword` / `ContinueKeyword` / `YieldKeyword` /
 *      `AsyncKeyword`）之后的换行，以及 `Identifier("async")`⏎`function`（TS 在这种 ASI 写法里
 *      把 `async` 发成 Identifier，关键字种类判定覆盖不到）。`return`⏎`expr`（返回 undefined）vs
 *      `return expr`（返回值）因此不同键。只在语义敏感的边界加标记，普通换行（`[...x]`⏎`.sort()`）
 *      不加，R386-L1 的误拒不复活。判定用**节点种类 + 下一个 token**，不用「token 文本是否在关键字
 *      名单里」：`obj.async(x)` 里的 `async` 是属性名、后面紧跟 `(`，换行不改变程序，不该被算成两种
 *      形态（评审 L1）。
 *   2) 祖先种类链（R397-H1 / R397-M1）：命中**之外**的差异（换行在 `yield` / `return` 与命中之间，
 *      或命中值被 `console.log(...)` 使用 vs 被丢弃）不会体现在命中 token 里，只能看命中所在的
 *      语法位置，例如 `ExpressionStatement>YieldExpression` vs `ExpressionStatement`、
 *      `ExpressionStatement>CallExpression` vs `ExpressionStatement`。建链时跳过**语义透明的包装**
 *      （括号 / `as` / `satisfies` / `<T>x` / `!`），否则 `([...x].sort())` 与 `[...x].sort()` 会被
 *      拆成两种形态（评审 L4）。
 *      `++` / `--` 的换行不设标记：合法代码里不存在「token 序列相同、程序不同」的对照组
 *      （`a`⏎`++b` 的单行写法 `a ++b` 本身是语法错误），加了只会把同一程序拆成两种形态。
 *
 * 3) 控制流上下文（#407 盲区 8）：链在最近语句处截止，`if` / `else` / 循环体 / `try` 等包裹
 *    只体现在语句**之上**，所以键再追加 `[ctx:…]`（`controlFlowPathOf`，从**命中**向上收集、
 *    止于命中所在函数）：`if (a) [...x].sort();` 是 `[ctx:if-then]`，裸 `[...x].sort();` 是
 *    `[ctx:bare]`。只编码**控制流槽位**，不编码语句文本；同一槽位里的不同变量名仍是同一形态。
 *    条件式 / 初始化式 / iterable / 判别式里的命中不在任何语句体里 ⇒ 恒为 `[ctx:bare]`
 *    （标签失真但不是 fail-open，见文件头盲区 8）。
 * 4) `yield*` 委托（#407）：`*` 是 `YieldExpression` 的 `asteriskToken`，落在命中节点之外，
 *    祖先链只能看到 `YieldExpression`，看不到委托 ⇒ 显式追加 `[yield:…]`。嵌套 yield 从外到内
 *    编码整条委托链（`[yield:delegate>plain]`），单层是 `[yield:delegate]` / `[yield:plain]`。
 *    `yield* [...x].sort()`（逐元素产出）与 `yield [...x].sort()`（产出整个数组）因此不同键。
 *
 * 剩下的（明确记录的）边界：`switch` case 体、跨语句控制流等仍不进入键，见文件头部盲区 8——
 * 不声称「无损」。
 * @param {ts.Node} node 命中节点（CallExpression）
 * @param {ts.SourceFile} sf 源文件
 * @returns {string}
 */
function hitFormOf(node, sf) {
  const tokens = [];
  let prev = null;
  const collect = (n) => {
    const children = n.getChildren(sf);
    if (children.length === 0) {
      // 空 `SyntaxList`（例如无参调用的 arguments）也会走到叶子分支，其 `getText` 是空串；
      // 直接 push 会让 join 后出现 `reverse (  )` 这样的双空格（R397-L3）。
      const text = n.getText(sf);
      if (text.length === 0) return;
      const line = sf.getLineAndCharacterOfPosition(n.getStart(sf)).line;
      if (prev && prev.line !== line && isAsiSensitiveBreak(prev, text)) {
        tokens.push(LINE_BREAK_MARKER);
      }
      tokens.push(text);
      prev = { kind: n.kind, text, line };
      return;
    }
    for (const child of children) collect(child);
  };
  collect(node);
  const context = controlFlowPathOf(node);
  const delegation = yieldDelegationOf(node);
  return (
    `${ancestorKindChainOf(node)} ${tokens.join(" ")}` +
    ` [ctx:${context}]` +
    (delegation ? ` [yield:${delegation}]` : "")
  );
}

/**
 * 受限产生式换行标记。`⏎` 不可能作为**裸 token** 出现在源码里（它只能出现在字符串 / 模板 / 正则
 * 字面量**内部**，且带引号定界 ⇒ 不会与真实 token 文本混淆），所以标记不会和源码文本撞车。
 */
const LINE_BREAK_MARKER = "⏎";

/**
 * 真实受限产生式（[no LineTerminator here]）**关键字 token** 的种类：关键字之后的换行会改变语义
 * （后面的表达式不再是它的操作数 / 操作数变成独立语句；`throw`⏎`expr` 则是语法错误，合法代码里
 * 本来就不出现，标记无害）。
 * 只看节点种类，不看文本：`obj.return` 里的 `return` 是 `Identifier`（名字位置），换行不改变
 * 程序（评审 L1）。`++` / `--` 不在此列，理由见 `hitFormOf` 注释（评审 L2）。
 */
const ASI_AFTER_KEYWORD_KINDS = new Set([
  ts.SyntaxKind.ReturnKeyword,
  ts.SyntaxKind.ThrowKeyword,
  ts.SyntaxKind.BreakKeyword,
  ts.SyntaxKind.ContinueKeyword,
  ts.SyntaxKind.YieldKeyword,
  ts.SyntaxKind.AsyncKeyword,
]);

/**
 * 相邻两个 token 之间的换行是否会改变程序（受限产生式 / ASI）。
 *
 *   1) 前一个 token 是真实关键字 token（`ReturnKeyword` … `AsyncKeyword`）：关键字之后换行会让
 *      后面的表达式不再是它的操作数（`return`⏎`expr`），或直接成为语法错误（`throw`）。
 *   2) `Identifier("async")` ⏎ `function`：`async function f(){}`（异步函数）与
 *      `async`⏎`function f(){}`（名字为 async 的表达式语句 + 普通函数声明）是两种程序，但前者的
 *      `async` 是 `AsyncKeyword`、后者的 `async` 被 TS 解析成 **`Identifier`**（AST 实测），规则 1
 *      覆盖不到 ⇒ 两条同键、一条登记同时放行（R397-M2，是上一版把「按 token 文本判定」收窄成
 *      「按关键字种类判定」时引入的回归）。
 *      只认「后一个 token 是 `function`」这一种两种写法都合法、换行必然触发 ASI 的形态：
 *      `obj.async(x)` / `obj.async`⏎`(x)` 的 `async` 是属性名、后面紧跟 `(`，不插标记（评审 L1）；
 *      属性名 / 声明名等「名字位置」因此天然被排除——判定看的是**后一个 token**，不是位置推断。
 * @param {{ kind: number, text: string }} prev 前一个 token 的节点种类与文本
 * @param {string} nextText 后一个 token 的文本
 * @returns {boolean}
 */
const isAsiSensitiveBreak = (prev, nextText) =>
  ASI_AFTER_KEYWORD_KINDS.has(prev.kind) ||
  (prev.kind === ts.SyntaxKind.Identifier && prev.text === "async" && nextText === "function");

/**
 * 节点种类名：`ts.SyntaxKind` 的**反向映射**不可靠——同一数值有多个名字时最后赋值的名字获胜
 * （243 上是 `FirstStatement`、127 上是 `LastFutureReservedWord`、19 上是 `FirstPunctuation`，
 * 以及弃用别名 300 `AssertClause` 盖住正名 `ImportAttributes`、301 `AssertEntry` 盖住
 * `ImportAttribute`，R397-L6）。所以这里不读反向映射，而是**取枚举里首个声明的名字**：
 * 区间别名（`First*` / `Last*`）与弃用别名都声明在正名之后，实测 28 组重名 kind 的首名都是正名。
 */
const SYNTAX_KIND_NAMES = (() => {
  const names = new Map();
  for (const [name, kind] of Object.entries(ts.SyntaxKind)) {
    if (typeof kind !== "number" || names.has(kind)) continue;
    names.set(kind, name);
  }
  return names;
})();

/** @param {number} kind @returns {string} */
const syntaxKindNameOf = (kind) => SYNTAX_KIND_NAMES.get(kind) ?? `#${kind}`;

/**
 * 语义透明的包装节点：只改写法、不改值。它们进入祖先链会把**同一程序**拆成两种形态（R397-L4），
 * 所以建链时跳过：`([...x].sort())` / `([...x].sort()) as number[]` / `[...x].sort()!` /
 * `<number[]>[...x].sort()` 与裸 `[...x].sort()` 必须同键。
 */
const TRANSPARENT_WRAPPER_KINDS = new Set([
  ts.SyntaxKind.ParenthesizedExpression,
  ts.SyntaxKind.AsExpression,
  ts.SyntaxKind.SatisfiesExpression,
  ts.SyntaxKind.TypeAssertionExpression,
  ts.SyntaxKind.NonNullExpression,
]);

/**
 * 命中 → 最近**语句**（含两端）的祖先节点种类链，例如 `ExpressionStatement>YieldExpression`、
 * `ExpressionStatement>CallExpression`、`VariableStatement>VariableDeclarationList>VariableDeclaration`。
 *
 * 形态键需要它（R397-H1 / R397-M1）：`yield [...x].sort()`（排序副本被 yield 出去）与
 * `yield`⏎`[...x].sort()`（ASI ⇒ yield undefined，排序结果被丢弃成独立语句）的**命中 token 完全
 * 相同**，差别只在命中之外——前者被 `YieldExpression` 包裹，后者本身就是一条表达式语句。
 * `console.log([...x].sort())`（结果被使用）与裸 `[...x].sort()`（结果被丢弃）同理。
 * 只取种类、不取语句文本：`const a = …` 与 `const b = …` 仍是同一形态，R386-L1 的跨行归一化不受
 * 影响。建链时跳过语义透明包装（括号 / `as` / `satisfies` / `<T>x` / `!`），否则 `([...x].sort())`
 * 与 `[...x].sort()` 会被拆成两种形态（评审 L4）。链止于最近语句（盲区 8）。
 * @param {ts.Node} node 命中节点
 * @returns {string}
 */
function ancestorKindChainOf(node) {
  const kinds = [];
  for (let n = node.parent; n; n = n.parent) {
    if (TRANSPARENT_WRAPPER_KINDS.has(n.kind)) continue;
    kinds.push(syntaxKindNameOf(n.kind));
    if (ts.isStatement(n)) break;
  }
  if (kinds.length === 0) return "SourceFile";
  return kinds.reverse().join(">");
}

/**
 * 控制流槽位：`child` 是 `node` 的哪个执行分支。只认**直接**包裹语句（或语句所在的块）的控制结构，
 * 不认 `switch` case（见头部盲区 8）。返回槽位名，其他父子关系返回 `null`。
 *
 * 为什么块本身不编码：`if (a) { hit }` 与 `if (a) hit` 是同一程序（块只加作用域，不改变命中程序），
 * 槽位由块的父节点（`IfStatement.thenStatement === block` 等）判定 ⇒ 两种写法同键。
 *
 * `else if` 链：内层 `if` 的 `elseStatement` 是内层 IfStatement ⇒ `else if` 体拿到两段槽位
 * （`if-else>if-then`），`else if` 链末尾的 `else` 体拿到 `if-else>if-else`。
 * @param {ts.Node} node 候选控制结构
 * @param {ts.Node} child 它的直接子节点（语句或块）
 * @returns {string | null}
 */
function controlFlowSlotOf(node, child) {
  switch (node.kind) {
    case ts.SyntaxKind.IfStatement:
      // `else if` 的 `elseStatement` 是内层 IfStatement：命中在内层 then 体时，两段槽位都会编码
      // （`if-else>if-then`），所以 `else if` 与裸 `if` 不同键。
      if (node.thenStatement === child) return "if-then";
      if (node.elseStatement === child) return "if-else";
      return null;
    case ts.SyntaxKind.WhileStatement:
      return node.statement === child ? "while-body" : null;
    case ts.SyntaxKind.DoStatement:
      return node.statement === child ? "do-body" : null;
    case ts.SyntaxKind.ForStatement:
      return node.statement === child ? "for-body" : null;
    case ts.SyntaxKind.ForInStatement:
      return node.statement === child ? "for-in-body" : null;
    case ts.SyntaxKind.ForOfStatement:
      return node.statement === child ? "for-of-body" : null;
    case ts.SyntaxKind.TryStatement:
      if (node.tryBlock === child) return "try-block";
      if (node.finallyBlock === child) return "finally-block";
      return null;
    case ts.SyntaxKind.CatchClause:
      return node.block === child ? "catch-block" : null;
    default:
      return null;
  }
}

/**
 * 命中的控制流槽位路径（从外到内，例如 `if-else>if-then`）；不在任何槽位里返回 `bare`。
 *
 * 口径（与文件头一致）：槽位描述的是**命中所在函数内**、命中语句所处的控制流位置。
 *   - 从命中节点向上走，遇到**函数边界**（函数声明 / 函数表达式 / 箭头函数 / 方法 / 构造器）就停：
 *     命中在嵌套函数体（箭头函数的块体或表达式体、函数表达式体）内时，函数**外面**的 `if` / 循环 /
 *     `try` 不进入槽位，记为 `bare`（R409-L2：此前实现从「最近语句」上溯，箭头函数**表达式体**的
 *     最近语句在函数之外 ⇒ 边界被穿过、外层 `if` 误入槽位）。
 *   - 块透明：`if (a) { hit }` 先走到 Block、再到 IfStatement，由后者判定槽位 ⇒ 带不带花括号同键。
 *   - 只认「语句体」位置：`if` / `while` 条件式、`for` 初始化式、`for-of` 的 iterable、`switch`
 *     判别式里的命中不在任何槽位 ⇒ `bare`（见文件头盲区 8）。
 * @param {ts.Node} hit 命中节点
 * @returns {string}
 */
function controlFlowPathOf(hit) {
  const slots = [];
  let child = hit;
  for (let n = hit.parent; n; n = n.parent) {
    if (ts.isFunctionLike(n) || ts.isSourceFile(n)) break;
    if (ts.isBlock(n)) {
      // 块本身的身份（if / loop / try 分支）由它的父节点判定；这里只把 child 换成本块继续上溯。
      child = n;
      continue;
    }
    const slot = controlFlowSlotOf(n, child);
    if (slot) slots.push(slot);
    child = n;
  }
  return slots.length === 0 ? "bare" : slots.reverse().join(">");
}

/**
 * 命中所在 yield 操作数链的委托状态：从外到内用 `>` 连接（`delegate` / `plain`），没有 yield
 * 祖先时返回 `null`。
 *
 * `*` 是 `YieldExpression.asteriskToken`，落在命中节点（CallExpression）之外，祖先链只能看到
 * `YieldExpression` 这个种类、看不到委托 ⇒ 不显式编码就会把 `yield* [...x].sort()`（逐元素产出）
 * 与 `yield [...x].sort()`（产出整个排序数组）合并成一种形态（#407）。嵌套 yield 全部编码
 * （例如 `yield* (yield [...x].sort())` ⇒ `delegate>plain`），否则外层委托差异仍会被合并。
 * 搜索遇到函数边界即停：闭包里的命中不属于外层 yield。
 * @param {ts.Node} node 命中节点
 * @returns {string | null}
 */
function yieldDelegationOf(node) {
  const delegations = [];
  for (let n = node.parent; n; n = n.parent) {
    if (ts.isFunctionLike(n)) break;
    if (ts.isYieldExpression(n)) delegations.push(n.asteriskToken ? "delegate" : "plain");
  }
  if (delegations.length === 0) return null;
  return delegations.reverse().join(">");
}

/**
 * 找出一个文件里的「浅拷贝后就地 sort/reverse」。
 * @param {string} file 相对 web/ 的路径（用于脚本种类与命中定位）
 * @param {string} text 源码
 * @returns {Array<{
 *   file: string,
 *   line: number,
 *   column: number,
 *   method: string,
 *   text: string,
 *   fullText: string,
 * }>}
 */
function findShallowCopySorts(file, text) {
  const sf = ts.createSourceFile(
    file,
    text,
    ts.ScriptTarget.Latest,
    true,
    scriptKindFor(file),
  );
  const ctx = buildContext(sf);
  const hits = [];
  const walk = (node) => {
    if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression)) {
      const method = node.expression.name.text;
      if (method === "sort" || method === "reverse") {
        const receiver = node.expression.expression;
        if (
          ts.isArrayLiteralExpression(receiver) &&
          receiver.elements.length === 1 &&
          ts.isSpreadElement(receiver.elements[0])
        ) {
          const source = receiver.elements[0].expression;
          if (classifyExpression(source, ctx, new Set()) === "array") {
            const { line, character } = sf.getLineAndCharacterOfPosition(node.getStart(sf));
            const callText = node.getText(sf);
            hits.push({
              file,
              line: line + 1,
              column: character + 1,
              method,
              // `text` 只保留**首行**：它是给人看的定位信息，也是片段（`snippet`）的匹配面。
              text: callText.split("\n")[0].trim(),
              // `fullText` 是形态键：祖先种类链 + AST token 序列（token 间单空格）+ 命中内受限
              // 产生式处的 `⏎` 换行标记 + 控制流槽位 `[ctx:…]` + yield 委托 `[yield:…]`
              // （见 `hitFormOf`）。多行链式命中的首行可能相同，但形态不同——「命中形态」必须按它
              // 计数，否则唯一性安全网会被首行击穿（R379-M1）；换行 / 缩进差异不算新形态（R386-L1），
              // 但命中内 ASI 敏感处的换行算（R397-L1），控制流槽位与 `yield*` 委托算（#407）。
              fullText: hitFormOf(node, sf),
            });
          }
        }
      }
    }
    ts.forEachChild(node, walk);
  };
  walk(sf);
  return hits;
}

/**
 * 应用例外登记：返回「仍需上报」的命中 + 登记诊断。
 *
 * 命中级唯一性：一条登记的 `snippet` 若在本文件里同时覆盖**两种以上命中形态**
 * （形态 = **祖先种类链 + token 序列 + 命中内受限产生式处的 `⏎` 换行标记 + 控制流槽位 `[ctx:…]`
 * + yield 委托 `[yield:…]`**，即 `hit.fullText`；**不是**首行 / 方法名 / 命中条数），说明片段过宽
 * （一次登记放行了不同写法），此时该登记
 * **不放行任何命中**（fail-closed：守卫照常上报），并产出一条诊断。
 * 同一形态在文件里重复出现（写法完全相同，换行 / 缩进不同也算相同）仍算一条登记。
 *
 * 片段（`snippet`）只在命中的**首行**（`hit.text`）里匹配：首行是给人看的定位信息，
 * 形态判定另有口径。多行链式命中的片段无法写得比首行更具体，所以形态不同就一定
 * fail-closed——这是有意的方向（宁可多报一条诊断，也不静默放行两种形态）。反过来，
 * 只差换行 / 缩进的同一 token 序列是同一形态，一条片段即可放行（R386-L1）。
 *
 * `form`（可选）是**形态约束**（形态键的子串，如 `[ctx:if-then]`）：只放行形态键包含该约束的命中。
 * 它解决的是「同一文件里两条**首行文本相同**、分处不同控制流槽位」的命中无法登记的问题
 * （R409-M1）：此时两条片段都会同时匹配两条命中，只能靠形态约束把两条登记拆开。带 `form` 的
 * 登记仍然受命中级唯一性约束——约束后若仍覆盖多种形态，依旧 fail-closed。
 * @param {ReadonlyArray<{
 *   file: string,
 *   line: number,
 *   column: number,
 *   method: string,
 *   text: string,
 *   fullText: string,
 * }>} hits
 * @param {ReadonlyArray<{ file: string, snippet: string, reason: string, form?: string }>} list
 * @returns {{
 *   hits: Array<{
 *     file: string,
 *     line: number,
 *     column: number,
 *     method: string,
 *     text: string,
 *     fullText: string,
 *   }>,
 *   diagnostics: Array<string>,
 * }}
 */
function applyAllowlist(hits, list) {
  const diagnostics = [];
  const excused = new Set();
  for (const entry of list) {
    // 只看**这条登记指向的文件**里的命中：登记对别的文件不适用（静默跳过，不产诊断）。
    const inFile = hits.filter((hit) => hit.file === entry.file);
    if (inFile.length === 0) continue;
    const snippetMatched = inFile.filter((hit) => hit.text.includes(entry.snippet));
    // `form`（可选）是**形态约束**：只放行形态键包含该约束的命中。用于区分「同一首行文本、
    // 分处不同控制流槽位」的多形态命中（R409-M1）——没有它时，两条片段都会同时匹配两条命中，
    // 该文件既不能一条放行、也不能两条放行。
    const matched =
      entry.form === undefined
        ? snippetMatched
        : snippetMatched.filter((hit) => hit.fullText.includes(entry.form));
    if (matched.length === 0) {
      // 形态约束没匹配上 ⇒ 登记是**静默 no-op**（用户看不出登记其实没生效）⇒ 产出诊断
      // （R409r2-L1′）。诊断写明文件、片段、`form` 的实际取值与候选形态键，便于照抄正确的值。
      if (entry.form !== undefined) {
        const candidates = [
          ...new Set((snippetMatched.length > 0 ? snippetMatched : inFile).map((hit) => hit.fullText)),
        ];
        const why =
          snippetMatched.length > 0
            ? `片段命中 ${snippetMatched.length} 条、但形态约束没匹配上`
            : "片段本身就没命中该文件的任何命中";
        diagnostics.push(
          `例外登记 ${JSON.stringify(entry.snippet)}（${entry.file}）的形态约束 ` +
            `${JSON.stringify(entry.form)} 未命中任何命中形态：${why}；` +
            `该文件的候选形态键为 ${candidates.map((text) => JSON.stringify(text)).join(" / ")} ` +
            `⇒ 本登记未放行任何命中` +
            `（请核对 form：它必须是整个形态键（祖先种类链 + token 序列 + 命中内 ${LINE_BREAK_MARKER} + ` +
            `控制流槽位 [ctx:…] + yield 委托 [yield:…]）的子串；建议用带方括号的完整分量，` +
            `如 "[ctx:if-then]" / "[yield:delegate]"）`,
        );
      }
      continue;
    }
    // 形态键 = 祖先种类链 + token 序列 + 命中内受限产生式处的 `⏎` + `[ctx:…]` + `[yield:…]`
    // （R379-M1 / R379-L1 / R397-L1 / #407）：
    //   - 用首行（`hit.text`）⇒ 多行链式命中首行相同 ⇒ 形态数恒为 1 ⇒ 过宽登记被静默放行；
    //   - 用方法名（`hit.method`）⇒ 同方法的不同写法被当成一种形态 ⇒ 同样被静默放行；
    //   - 用命中条数（`matched.length`）⇒ 同一形态重复出现被误判成过宽 ⇒ 合法登记被拒；
    //   - 丢掉 ASI 敏感处的换行（例如 `return`⏎`expr` 压成 `return expr`）⇒ 语义不同的写法被合并
    //     ⇒ 一条登记静默放行两种程序（R397-L1）；
    //   - 丢掉祖先种类链（`yield`⏎命中 / 值被 `console.log` 使用）⇒ 命中 token 相同、程序不同
    //     ⇒ 一条登记同时放行（R397-H1 / R397-M1）；
    //   - 丢掉控制流槽位（`if (a) [...x].sort();` vs 裸 `[...x].sort();`）⇒ 条件执行与无条件执行
    //     被合并（#407 盲区 8）；
    //   - 丢掉 `yield*` 委托（`yield*` vs `yield`）⇒ 逐元素产出与产出整个数组被合并（#407）。
    const forms = new Set(matched.map((hit) => hit.fullText));
    if (forms.size > 1) {
      const formsText = [...forms].map((text) => JSON.stringify(text)).join(" / ");
      if (entry.form === undefined) {
        // 不带 `form`：片段同时指向多种形态。片段只能匹配命中首行（已经是最具体）⇒ 收紧点在 `form`。
        diagnostics.push(
          `例外片段 ${JSON.stringify(entry.snippet)}（${entry.file}）同时覆盖 ${forms.size} 种命中形态：` +
            `${formsText} ⇒ 已不放行` +
            `（片段过宽：片段只能匹配命中首行、已是最具体，收紧点在于形态；同一首行文本的多形态命中` +
            `请用 form 形态约束分别登记，如 form: "[ctx:if-then]"）`,
        );
      } else {
        // 带 `form`：形态约束仍指向多种形态 ⇒ 收紧点是 `form` 本身（片段无法再收紧）。
        diagnostics.push(
          `例外片段 ${JSON.stringify(entry.snippet)} + 形态约束 ${JSON.stringify(entry.form)}（${entry.file}）` +
            `同时覆盖 ${forms.size} 种命中形态：${formsText} ⇒ 已不放行` +
            `（请把 form 约束写得更精确：片段只能匹配命中首行、已是最具体，收紧点在于 form；` +
            `form 是整个形态键的子串匹配，建议用带方括号的完整分量，如 "[ctx:if-then]"）`,
        );
      }
      continue;
    }
    for (const hit of matched) excused.add(hit);
  }
  return { hits: hits.filter((hit) => !excused.has(hit)), diagnostics };
}

/**
 * 扫描给定文件（绝对路径），返回未登记例外的命中 + 登记诊断。
 * @param {ReadonlyArray<string>} absFiles
 * @param {ReadonlyArray<{ file: string, snippet: string, reason: string, form?: string }>} list
 */
function scanFiles(absFiles, list) {
  const hits = [];
  const diagnostics = [];
  for (const abs of absFiles) {
    const file = toPosix(relative(WEB_ROOT, abs));
    const applied = applyAllowlist(findShallowCopySorts(file, readFileSync(abs, "utf8")), list);
    hits.push(...applied.hits);
    diagnostics.push(...applied.diagnostics);
  }
  return { hits, diagnostics };
}

/** 全树扫描：返回未登记例外的命中（含 `file:line:column`）+ 登记诊断。 */
function scanTree(list = ALLOWLIST) {
  return scanFiles(listScanFiles(), list);
}

/** 命中的人读形态：`文件:行:列  [...源码].sort()`，附可操作修法。 */
const formatHit = (hit) =>
  `${hit.file}:${hit.line}:${hit.column}  ${hit.text}` +
  `  → 改用 ${hit.method === "sort" ? "toSorted(...)" : "toReversed(...) / findLast(...)"}`;

test("全树不得存在 [...数组].sort() / [...数组].reverse() 浅拷贝（js/copying-array-methods）", () => {
  const { hits, diagnostics } = scanTree();
  const found = hits.map(formatHit);
  assert.deepEqual(
    found,
    [],
    "以下位置仍在「先浅拷贝再就地排序/反转」，应改用 toSorted() / toReversed() / findLast()" +
      "（判定口径与盲区见本文件头部注释）：\n" +
      found.join("\n") +
      (diagnostics.length > 0 ? "\n（例外登记诊断）\n" + diagnostics.join("\n") : ""),
  );
});

// ---------- 守卫自检：判定器必须真的会命中，也不能误伤合法的 iterable 展开 ----------
//
// 下面这些用例不是「多测几个正常输入」，而是钉住判定器的**能力边界**：
//   - 正向探针覆盖 #337 的两种真实形态（数组变量、`?? []` 兜底 + 多行链式）与 JSDoc 返回数组；
//   - 负向探针覆盖合法 iterable 展开（matchAll / Map.values / Set / Map / 生成器 / 字符串 / 未知名）。
// 任何把判定器改成恒不命中（例如误删 classifyExpression 分支）或放宽成裸正则的改动，都会在这里变红。

const POSITIVE_PROBES = [
  {
    name: "数组变量",
    src: [
      "const arr = [3, 1, 2];",
      "const sorted = [...arr].sort((a, b) => a - b);",
      "",
    ].join("\n"),
    expected: [{ line: 2, method: "sort" }],
  },
  {
    name: "数组字面量",
    src: ["const sorted = [...[3, 1, 2]].sort();", ""].join("\n"),
    expected: [{ line: 1, method: "sort" }],
  },
  {
    name: "带数组类型标注的参数",
    src: [
      "function reverseAll(ranges: CommentRange[]) {",
      "  return [...ranges].reverse();",
      "}",
      "",
    ].join("\n"),
    expected: [{ line: 2, method: "reverse" }],
  },
  {
    name: "#337 真实形态：`?? []` 兜底 + 多行链式 reverse",
    src: [
      "const ranges = ts.getLeadingCommentRanges(src, 0) ?? [];",
      "const jsdoc = [...ranges]",
      "  .reverse()",
      "  .find((range) => range);",
      "",
    ].join("\n"),
    expected: [{ line: 2, method: "reverse" }],
  },
  {
    name: "JSDoc @returns {Array<...>} 的本地函数返回值",
    src: [
      "/**",
      " * @returns {Array<[number, number]>} 区间",
      " */",
      "function literalSpansOf(src) {",
      "  return [];",
      "}",
      "const spans = [...literalSpansOf(src)].sort((a, b) => a[0] - b[0]);",
      "",
    ].join("\n"),
    expected: [{ line: 7, method: "sort" }],
  },
  {
    name: "R2：`Object.values(...)` 返回数组（不是迭代器），真浅拷贝必须报",
    src: [
      "const sorted = [...Object.values({ a: 3, b: 1 })].sort((a, b) => a - b);",
      "",
    ].join("\n"),
    expected: [{ line: 1, method: "sort" }],
  },
  {
    name: "R369-L1：泛型里的箭头函数 `=>` 不当括号（`Array<() => string | number>` 仍是纯数组）",
    src: [
      "function sortByKey(x: Array<() => string | number>) {",
      "  return [...x].sort((a, b) => a - b);",
      "}",
      "",
    ].join("\n"),
    expected: [{ line: 2, method: "sort" }],
  },
];

test("守卫自检：数组源浅拷贝必须被定位到「文件:行」", () => {
  for (const { name, src, expected } of POSITIVE_PROBES) {
    const hits = findShallowCopySorts("probe.ts", src);
    assert.deepEqual(
      hits.map(({ line, method }) => ({ line, method })),
      expected,
      `${name}：判定器必须命中并给出行号；漏掉说明判定口径被静默收窄`,
    );
    assert.ok(
      hits.every(({ file }) => file === "probe.ts"),
      `${name}：命中必须带上文件名`,
    );
  }
});

const SAFE_PROBES = [
  "const x = [...src.matchAll(/a/g)].sort();",
  "const x = [...map.values()].sort();",
  "const x = [...map.keys()].reverse();",
  "const x = [...map.entries()].sort();",
  "const x = [...new Set([1, 2])].sort();",
  "const x = [...new Map([[1, 2]])].reverse();",
  "const x = [...gen()].sort();",
  'const x = [..."abc"].sort();',
  "const x = [...unknownThing].reverse();",
  "const x = [...(typeof flag === 'boolean' ? [] : [])].sort();",
  // R1：union 整体不是数组 → 按未知放行（`Set` 没有 toSorted，`[...x]` 是必要拷贝）。
  "function f(x: Set<number> | number[]) { return [...x].sort((a, b) => a - b); }",
  // R369-L1：`=>` 的 `>` 不是泛型右括号 ⇒ `Map<string, () => number[]>` 仍是 Map（合法 spread，不报）。
  "function f(x: Map<string, () => number[]>) { return [...x].sort((a, b) => a - b); }",
];

test("守卫自检：合法 iterable spread 不得误报（matchAll / Map.values / Set / 生成器 / 字符串）", () => {
  for (const src of SAFE_PROBES) {
    const hits = findShallowCopySorts("probe.ts", src);
    assert.deepEqual(
      hits.map(formatHit),
      [],
      `合法 iterable 展开不得被判红（否则守卫无法落地）：${src}`,
    );
  }
});

test("扫描范围自检：覆盖 src 与 scripts，跳过依赖 / 构建产物 / 生成的 baseline", () => {
  const files = listScanFiles().map((abs) => toPosix(relative(WEB_ROOT, abs)));

  assert.ok(
    files.length > 50,
    `扫描文件数异常偏少（${files.length}）：遍历可能断了，守卫会变成恒绿`,
  );
  for (const required of [
    "src/features/review/ReviewPage.tsx",
    "scripts/group-proposals-doc.test.mjs",
  ]) {
    assert.ok(files.includes(required), `扫描范围必须包含 ${required}`);
  }
  assert.ok(
    !files.includes("src/api/types.gen.ts"),
    "生成的 baseline（*.gen.ts）应跳过：改动会被生成器覆盖",
  );
  assert.ok(
    !files.some(
      (file) =>
        file.includes("node_modules/") ||
        file.startsWith("dist/") ||
        file.includes("/dist/"),
    ),
    "不得扫描 node_modules / dist",
  );
});

// ---------- 例外登记（ALLOWLIST）的校验与生效（R369-M1 / R369-L3） ----------
//
// 登记规则见文件头部「例外登记」段：只按「文件 + 片段 + 理由」逐条登记，不做整文件跳过。
// 这里用**临时构造的登记**断言，不依赖仓库现状（仓库的 ALLOWLIST 当前为空）。

test("例外登记校验：合法短片段被接受，空 / 纯空白 / 重复片段抛错", () => {
  // 合法但很短的片段必须能被登记：`[...x]` 确实出现在真实命中 `[...x].sort()` 里，
  // 长度不是「片段唯一性」的代理，不能拿字符数当门槛。
  assert.doesNotThrow(
    () =>
      validateAllowlist([
        { file: "src/features/review/ReviewPage.tsx", snippet: "[...x]", reason: "合法短片段" },
      ]),
    "合法短片段不得被拒绝：长度不是唯一性的代理",
  );
  // 空 snippet ⇒ `hit.text.includes("")` 恒真 ⇒ 退化成整文件跳过 ⇒ 必须抛错。
  assert.throws(
    () => validateAllowlist([{ file: "src/a.ts", snippet: "", reason: "空片段" }]),
    /snippet/,
    "空 snippet 必须抛错",
  );
  // 纯空白 snippet 同上（`includes("   ")` 不是恒真，但仍是几乎无意义的过宽片段）。
  assert.throws(
    () => validateAllowlist([{ file: "src/a.ts", snippet: "   ", reason: "空白片段" }]),
    /snippet/,
    "纯空白 snippet 必须抛错",
  );
  // 重复登记（同一 file + snippet）⇒ 两条理由指向同一处命中，登记失去逐条意义 ⇒ 必须抛错。
  assert.throws(
    () =>
      validateAllowlist([
        { file: "src/a.ts", snippet: "[...x]", reason: "第一次" },
        { file: "src/a.ts", snippet: "[...x]", reason: "重复" },
      ]),
    /重复/,
    "重复登记必须抛错",
  );
  // 缺 file / reason 同样必须抛错（登记三要素缺一不可）。
  assert.throws(
    () => validateAllowlist([{ file: "  ", snippet: "[...x]", reason: "理由" }]),
    /file/,
    "空 file 必须抛错",
  );
  assert.throws(
    () => validateAllowlist([{ file: "src/a.ts", snippet: "[...x]", reason: " " }]),
    /reason/,
    "空 reason 必须抛错",
  );
});

test("例外登记被扫描采信：唯一片段只放行它覆盖的命中，过宽片段不放行任何命中", () => {
  const dir = join(WEB_ROOT, ".tmp", "to-sorted-allowlist-test");
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(dir, { recursive: true });
  const abs = join(dir, "probe.ts");
  writeFileSync(
    abs,
    [
      "const arr = [3, 1, 2];",
      "const sorted = [...arr].sort((a, b) => a - b);",
      "const other = [9, 8, 7];",
      "const rev = [...other].reverse();",
      "",
    ].join("\n"),
    "utf8",
  );
  const file = toPosix(relative(WEB_ROOT, abs));
  try {
    // 未登记 ⇒ 两条命中都要上报。
    const bare = scanFiles([abs], []);
    assert.equal(bare.hits.length, 2, "未登记例外时命中必须照常上报");

    // 登记合法短片段（只覆盖一种命中形态）⇒ 只放行它对应的那一条，另一条仍要上报。
    const scoped = scanFiles([abs], [{ file, snippet: "[...arr]", reason: "合法短片段例外" }]);
    assert.deepEqual(
      scoped.hits.map((hit) => hit.text),
      ["[...other].reverse()"],
      "登记的片段必须只放行它覆盖的命中",
    );
    assert.deepEqual(scoped.diagnostics, [], "片段只覆盖一种形态时不应产生诊断");

    // 过宽片段（同时覆盖两种命中形态）⇒ 不放行任何命中（fail-closed）+ 产出诊断。
    const broad = scanFiles([abs], [{ file, snippet: "].", reason: "过宽片段" }]);
    assert.equal(broad.hits.length, 2, "过宽片段不得放行任何命中");
    assert.equal(broad.diagnostics.length, 1, "过宽片段必须产出诊断");
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }

  // 仓库自身的登记不得产生诊断（当前为空表）。
  assert.deepEqual(scanTree().diagnostics, [], "仓库自身的例外登记不得产生过宽片段诊断");
});

// ---------- 命中级唯一性：形态键是「祖先种类链 + token 序列（含 ASI 换行标记 + 控制流槽位 + yield 委托）」，不是首行 / 方法名 / 条数 ----------
//
// R379-M1：PR #379 的形态键用的是 `hit.text`——命中的**首行**。多行链式命中的首行相同
//   （`[...x]\n  .sort(...)` 与 `[...x]\n  .reverse()` 都以 `[...x]` 开头）⇒ 形态数恒为 1
//   ⇒ 过宽登记被**静默放行**两种不同形态 ⇒ 两条违规都不会上报、也**没有任何诊断**（安全网击穿）。
//   多行链式是真实形态（本文件自己的正向探针「`?? []` 兜底 + 多行链式 reverse」就是多行）。
// R379-L1：形态计数的口径（按形态 / 按条数 / 按方法名）没有任何用例钉住——PR #379 的两条命中
//   在 text / method / 条数三个维度上**同时**不同，所以把键换成 method 或换成条数都恒绿。
//
// 下面三条用例把三个维度分别钉住（形态键 = 祖先种类链 + token 序列 + 命中内受限产生式处的 `⏎` +
// 控制流槽位 + yield 委托，见 `hitFormOf`）：
//   A) 多行链式、**首行相同**、形态不同 ⇒ 过宽登记必须 fail-closed + 产出诊断（钉住「不是首行」）；
//   B) 多行链式、**首行相同**、**方法名也相同**、写法不同 ⇒ 仍必须 fail-closed（钉住「不是方法名」）；
//   C) **同一形态重复出现**（写法完全相同）⇒ 一条登记放行全部（钉住「不是条数」）。

/**
 * 在 `web/.tmp/` 下写一个探针文件、跑 `scanFiles`、用完删掉。
 * @param {string} src 探针源码
 * @param {ReadonlyArray<{ file: string, snippet: string, reason: string }>} list 例外登记
 * @returns {{ file: string, hits: Array<object>, diagnostics: Array<string> }}
 */
function scanProbe(src, list) {
  const dir = join(WEB_ROOT, ".tmp", "to-sorted-form-key-test");
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(dir, { recursive: true });
  const abs = join(dir, "probe.ts");
  writeFileSync(abs, src, "utf8");
  const file = toPosix(relative(WEB_ROOT, abs));
  try {
    const scanned = scanFiles([abs], list);
    return { file, hits: scanned.hits, diagnostics: scanned.diagnostics };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test("命中形态不是首行：多行链式同首行、不同形态 ⇒ 过宽登记 fail-closed 并产出诊断（R379-M1）", () => {
  // 两条多行链式命中：首行**完全相同**（`[...arr]`），但形态不同（sort / reverse）。
  // 形态键若退化成首行 ⇒ 形态数 = 1 ⇒ 登记被静默放行 ⇒ 两条违规都不上报、也没有诊断。
  const src = [
    "const arr = [3, 1, 2];",
    "const a = [...arr]",
    "  .sort((x, y) => x - y);",
    "const b = [...arr]",
    "  .reverse();",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 2, "探针本身必须命中两条多行链式写法（否则用例空转）");
  assert.deepEqual(
    bare.hits.map((hit) => hit.text),
    ["[...arr]", "[...arr]"],
    "两条命中的首行必须真的相同（这正是安全网被击穿的入口）",
  );

  const applied = scanProbe(src, [{ file: bare.file, snippet: "[...arr]", reason: "片段只覆盖首行" }]);
  assert.equal(
    applied.hits.length,
    2,
    "过宽登记必须 fail-closed：首行相同不代表形态相同，两条形态不同的命中都不得被放行",
  );
  assert.equal(
    applied.diagnostics.length,
    1,
    "过宽登记必须产出诊断：静默放行两种形态等于把安全网关掉",
  );
  assert.ok(
    applied.diagnostics[0].includes("[...arr]"),
    `诊断必须点名过宽片段：${applied.diagnostics[0]}`,
  );
});

test("命中形态不是方法名：多行链式同首行、同方法、不同写法 ⇒ 仍须 fail-closed（R379-L1）", () => {
  // 与上一条同首行，但**方法名也相同**（都是 sort）——只有写法不同。
  // 形态键若退化成方法名 ⇒ 形态数 = 1 ⇒ 过宽登记被静默放行。
  const src = [
    "const arr = [3, 1, 2];",
    "const a = [...arr]",
    "  .sort((x, y) => x - y);",
    "const b = [...arr]",
    "  .sort((x, y) => y - x);",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 2, "探针本身必须命中两条多行链式写法（否则用例空转）");
  assert.deepEqual(
    bare.hits.map((hit) => hit.method),
    ["sort", "sort"],
    "两条命中的方法名必须真的相同（否则本用例钉不住「不是方法名」）",
  );

  const applied = scanProbe(src, [{ file: bare.file, snippet: "[...arr]", reason: "片段只覆盖首行" }]);
  assert.equal(
    applied.hits.length,
    2,
    "形态键不得退化成方法名：写法不同就是不同形态，同首行同方法的两种写法都不得被放行",
  );
  assert.equal(applied.diagnostics.length, 1, "过宽登记必须产出诊断");
});

test("命中形态按形态计数而非按条数：同一形态重复出现 ⇒ 一条登记放行全部（R379-L1）", () => {
  // 两条**写法完全相同**的命中（同一形态在文件里出现两次）⇒ 一条登记必须放行两者。
  // 形态计数若退化成命中条数 ⇒ 形态数 = 2 ⇒ 合法登记被误判成过宽 ⇒ 两条都不放行。
  const src = [
    "const arr = [3, 1, 2];",
    "const a = [...arr].sort((x, y) => x - y);",
    "const b = [...arr].sort((x, y) => x - y);",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 2, "探针本身必须命中两条相同写法的命中（否则用例空转）");

  const applied = scanProbe(src, [
    { file: bare.file, snippet: "[...arr].sort", reason: "同一形态的合法例外" },
  ]);
  assert.equal(
    applied.hits.length,
    0,
    "同一形态重复出现仍算一种形态：一条登记必须放行全部（形态计数 ≠ 条数计数）",
  );
  assert.deepEqual(
    applied.diagnostics,
    [],
    "同一形态重复出现不得产生过宽诊断",
  );
});

// ---------- 命中级唯一性：形态键必须与换行 / 缩进无关（R386-L1） ----------
//
// R386-L1：形态键若只把「已有空白串」压成一个空格（`replace(/\s+/g, " ")`），跨行处不会补空格：
//   `[...arr]\n  .sort(...)` ⇒ `"[...arr] .sort(...)"`，单行 `[...arr].sort(...)` ⇒
//   `"[...arr].sort(...)"` ⇒ 同一逻辑形态被算成两种 ⇒ 覆盖首行公共前缀的合法登记被 fail-closed
//   （误拒），诊断反而说片段「过宽」。这是 R379 当时「形态键必须无损」口径（**本文件已不再声称
//   无损**，见头部盲区 8）的反方向残留：误拒方向本身是安全的，但换行 / 缩进本来就不是新形态。
//   修法：形态 = 命中的 AST token 序列（token 间单空格）+ 祖先种类链（R397 追加，见 `hitFormOf`），
//   跨行 / 缩进差异在 token 化时消失，字面量（字符串 / 模板 / 正则）内部空白仍逐字保留；**唯一**保留
//   换行的是命中**内部**受限产生式处的 `⏎` 标记（R397-L1）——链式 `[...x]`⏎`.sort()` 这类普通换行
//   不在此列，加标记会把同一程序拆成两种形态。

test("命中形态跨行归一化：多行与单行同一写法属一种形态 ⇒ 一条登记放行（R386-L1）", () => {
  // 同一逻辑形态只差换行 / 缩进：多行链式 `[...arr]\n  .sort(...)` 与单行 `[...arr].sort(...)`。
  const src = [
    "const arr = [3, 1, 2];",
    "const a = [...arr]",
    "  .sort((x, y) => x - y);",
    "const b = [...arr].sort((x, y) => x - y);",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 2, "探针本身必须命中多行与单行两条写法（否则用例空转）");
  assert.deepEqual(
    bare.hits.map((hit) => hit.text),
    ["[...arr]", "[...arr].sort((x, y) => x - y)"],
    "两条命中的首行不同：多行命中的首行只有 `[...arr]`，单行命中的首行带完整调用",
  );
  assert.equal(
    bare.hits[0].fullText,
    bare.hits[1].fullText,
    "同一逻辑形态的形态键必须相同：换行 / 缩进不是新形态（R386-L1）",
  );

  const applied = scanProbe(src, [
    { file: bare.file, snippet: "[...arr]", reason: "多行与单行同一形态的合法例外" },
  ]);
  assert.equal(
    applied.hits.length,
    0,
    "同一种形态不得因跨行写法被算成两种而 fail-closed（R386-L1 现状是误拒）",
  );
  assert.deepEqual(applied.diagnostics, [], "形态相同不应被诊断成「片段过宽」");
});

// ---------- 形态键必须是 token 序列：字面量内部空白有语义（R397-M1） ----------
//
// `hitFormOf` 不直接 `replace(/\s+/g, "")`（去掉所有空白）的理由必须有用例钉住，否则把实现
// 换成「去所有空白」会合并**不同**写法而全库恒绿：`"en US"` 与 `"enUS"`、`/a b/` 与 `/ab/`
// 是不同代码，却被算成一种形态 ⇒ 覆盖两者的宽片段登记被静默接受（`hits=0, diag=[]`，fail-open）。
// token 序列保留字面量原文 ⇒ 两种形态 ⇒ 让每条登记只放行一种形态（fail-closed）。

test("形态键保留字面量内部空白：去所有空白会合并不同写法 ⇒ 宽片段仍须 fail-closed（R397-M1）", () => {
  const probes = [
    {
      name: '字符串字面量 "en US" / "enUS"',
      src: [
        "const arr = [3, 1, 2];",
        'const a = [...arr].sort((x, y) => x.localeCompare(y, "en US"));',
        'const b = [...arr].sort((x, y) => x.localeCompare(y, "enUS"));',
        "",
      ].join("\n"),
    },
    {
      name: "正则字面量 /a b/ vs /ab/",
      src: [
        "const arr = [3, 1, 2];",
        "const a = [...arr].sort((x, y) => (/a b/.test(x) ? 1 : -1));",
        "const b = [...arr].sort((x, y) => (/ab/.test(x) ? 1 : -1));",
        "",
      ].join("\n"),
    },
  ];

  for (const { name, src } of probes) {
    const bare = scanProbe(src, []);
    assert.equal(bare.hits.length, 2, `${name}：探针必须命中两条写法（否则用例空转）`);
    assert.notEqual(
      bare.hits[0].fullText,
      bare.hits[1].fullText,
      `${name}：字面量内部空白有语义，形态键不得把两条写法合并（去掉所有空白会 fail-open）`,
    );

    const applied = scanProbe(src, [
      { file: bare.file, snippet: "[...arr].sort", reason: "同时覆盖两种形态的过宽片段" },
    ]);
    assert.equal(applied.hits.length, 2, `${name}：两种形态都不得被宽片段放行（fail-closed）`);
    assert.equal(applied.diagnostics.length, 1, `${name}：宽片段必须产出诊断`);
  }
});

test("形态键不得为空 token 残留双空格（R397-L3）", () => {
  const [hit] = scanProbe(["const arr = [1];", "const rev = [...arr].reverse();", ""].join("\n"), []).hits;
  assert.ok(hit, "探针必须命中无参 reverse（否则用例空转）");
  assert.doesNotMatch(hit.fullText, / {2}/, `空参数列表不得在形态键里留下双空格：${hit.fullText}`);
});

// ---------- 形态键必须保留 ASI 语义与「命中之外」的位置差异（R397-L1 / R397-H1 / R397-M1） ----------
//
// 形态键的两个补充各覆盖一类差异，口径按**事实**写（R397-H2，不夸大）：
//   (a) `⏎` 只覆盖**命中 token 区间内部**的受限产生式换行：token 化会丢掉 token 之间的换行，而
//       `return`⏎`expr` 与 `return expr`（都在回调体里 ⇒ 换行在命中内部）token 序列完全相同，
//       程序却不同（返回 undefined vs 返回值）⇒ 那里插标记。
//   (b) **祖先种类链**覆盖**命中之外**的差异：换行落在 `yield` / `return` / `console.log(...)` 与
//       命中之间时，标记进不了命中 token 区间，只能看命中被谁包裹：
//         `yield [...x].sort()`（`ExpressionStatement>YieldExpression`，产出排序副本）
//         vs `yield`⏎`[...x].sort()`（`ExpressionStatement`，yield undefined、排序结果被丢成独立
//         语句；运行时 `[...g1()]` 是 `[[1,2,3]]`，`[...g2()]` 是 `[undefined]`）（R397-H1）；
//         `console.log([...x].sort())`（`ExpressionStatement>CallExpression`，结果被使用）vs 裸
//         `[...x].sort()`（结果被丢弃）（R397-M1）。
// 每条用例都断言「一条登记不得同时放行两种写法」，并钉住键的哪一部分在做区分：
//   - 去掉 `⏎` 标记 ⇒ 命中内 `return`⏎ / `yield`⏎ 两条变红；
//   - 去掉祖先种类链 ⇒ `return` 语句、`yield` 包裹、`console.log` 包裹三条变红。
// 键一律按 `new Set(hits.map(...))` 断言，不依赖命中扫描顺序（评审 L3）。

/** 探针的形态键集合：只用集合/查找断言，不依赖命中扫描顺序（评审 L3）。 */
const formKeysOf = (hits) => new Set(hits.map((hit) => hit.fullText));

test("形态键保留 ASI：`return`⏎表达式 与 `return 表达式` 必须不同 ⇒ 一条登记不得同时放行（R397-L1）", () => {
  // 两条命中的**首行**都含 `[...arr].sort`（同一片段会同时覆盖它们）；差别只在 `return` 后的换行：
  // 前者是「返回 undefined，x - y 变成无用独立语句」，后者是「返回 x - y」。
  const src = [
    "const arr = [3, 1, 2];",
    "const a = [...arr].sort((x, y) => { return",
    "  x - y; });",
    "const b = [...arr].sort((x, y) => { return x - y; });",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 2, "探针本身必须命中两条写法（否则用例空转）");
  assert.ok(
    bare.hits.every((hit) => hit.text.includes("[...arr].sort")),
    "两条命中的首行必须都含 `[...arr].sort`：这是宽片段会同时覆盖两者的入口",
  );
  const keys = formKeysOf(bare.hits);
  assert.ok(
    [...keys].some((key) => key.includes("⏎")),
    `ASI 处的换行必须留在形态键里（否则两种程序同键 ⇒ fail-open）：${[...keys].join(" / ")}`,
  );
  assert.equal(
    keys.size,
    2,
    "`return`⏎表达式（返回 undefined）与 `return 表达式`（返回值）是不同程序，形态键必须不同" +
      "（去掉换行标记 ⇒ 同键 ⇒ 一条登记静默放行两种语义）",
  );

  const applied = scanProbe(src, [
    { file: bare.file, snippet: "[...arr].sort", reason: "同时覆盖两种 ASI 语义的过宽片段" },
  ]);
  assert.equal(
    applied.hits.length,
    2,
    "ASI 语义不同的两种写法都不得被同一条登记放行（fail-closed，否则 fail-open）",
  );
  assert.equal(applied.diagnostics.length, 1, "过宽片段必须产出诊断");
});

test("形态键保留 ASI：生成器体里的 `yield`⏎表达式 与 `yield 表达式` 也必须不同（R397-L1）", () => {
  // 第二条受限产生式（`yield`）：`yield`⏎`x - y` ⇒ 先 `yield`（无操作数）再算 `x - y`；
  // 单行 `yield x - y` ⇒ 产出 `x - y` 的值。去掉换行后 token 序列相同。
  const src = [
    "const arr = [3, 1, 2];",
    "const a = [...arr].sort((x, y) => { function* g() { yield x - y; } return 0; });",
    "const b = [...arr].sort((x, y) => { function* g() { yield",
    "  x - y; } return 0; });",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 2, "探针本身必须命中两条写法（否则用例空转）");
  assert.equal(
    formKeysOf(bare.hits).size,
    2,
    "`yield`⏎表达式 与 `yield 表达式` 语义不同，形态键必须不同（去掉换行标记会合并两种程序）",
  );

  const applied = scanProbe(src, [
    { file: bare.file, snippet: "[...arr].sort", reason: "同时覆盖两种 yield 语义的过宽片段" },
  ]);
  assert.equal(applied.hits.length, 2, "两种 yield 语义都不得被同一条登记放行（fail-closed）");
  assert.equal(applied.diagnostics.length, 1, "过宽片段必须产出诊断");
});

test("形态键含祖先种类链：`yield [...x].sort()` 与 `yield`⏎`[...x].sort()` 必须不同（R397-H1）", () => {
  // 换行落在 `yield` 与命中**之间**：标记进不了命中 token 区间，两种写法的命中 token 完全相同。
  // 前者：排序副本被 yield 出去（运行时 `[[1,2,3]]`）；后者：`yield` 产 undefined，排序结果被丢成
  // 独立语句（运行时 `[undefined]`）。只有祖先种类链能区分：`…>YieldExpression` vs 裸语句。
  const src = [
    "const arr = [3, 1, 2];",
    "function* g1() {",
    "  yield [...arr].sort((x, y) => x - y);",
    "}",
    "function* g2() {",
    "  yield",
    "  [...arr].sort((x, y) => x - y);",
    "}",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 2, "探针本身必须命中两条写法（否则用例空转）");
  assert.ok(
    bare.hits.every((hit) => hit.text.includes("[...arr].sort")),
    "两条命中的首行必须都含 `[...arr].sort`：这是宽片段会同时覆盖两者的入口",
  );
  const keys = formKeysOf(bare.hits);
  assert.ok(
    [...keys].some((key) => key.startsWith("ExpressionStatement>YieldExpression ")),
    `被 yield 包裹的命中必须体现在祖先链里：${[...keys].join(" / ")}`,
  );
  assert.ok(
    [...keys].some((key) => key.startsWith("ExpressionStatement ")),
    `ASI 换行后命中落在独立表达式语句上：${[...keys].join(" / ")}`,
  );
  assert.equal(
    keys.size,
    2,
    "yield 排序副本 vs yield undefined（排序结果被丢）是不同程序，形态键必须不同" +
      "（丢祖先链 ⇒ 同键 ⇒ 一条登记静默放行两种语义）",
  );

  const applied = scanProbe(src, [
    { file: bare.file, snippet: "[...arr].sort", reason: "同时覆盖「yield 值 / 丢弃值」两种写法" },
  ]);
  assert.equal(
    applied.hits.length,
    2,
    "两种写法都不得被同一条登记放行（fail-closed；评审实测丢祖先链时 remaining=0、diag=0）",
  );
  assert.equal(applied.diagnostics.length, 1, "过宽片段必须产出诊断");
});

// ---------- 形态键的控制流上下文与 `yield*` 委托（#407 盲区 8） ----------
//
// 旧形态键在**最近语句**处截止（见 `hitFormOf` / 头部盲区 8），所以两种「命中 token 与最近语句都
// 相同、差别只在语句之上」的写法同键：
//   (a) `if (a) [...x].sort();` 与裸 `[...x].sort();`——控制流包裹不进入形态键；
//   (b) `yield* [...x].sort()` 与 `yield [...x].sort()`——`*`（`YieldExpression.asteriskToken`）
//       落在命中节点之外。
// 两者都是「一条登记同时放行两种写法」的 fail-open 入口。修后形态键追加 `[ctx:…]`（控制流槽位）
// 与 `[yield:…]`（委托与否），下面同时钉住键的差异与「收紧后唯一性校验仍 fail-closed」。

test("形态键纳入控制流上下文：`if` 体与裸语句必须不同，带不带花括号仍同键（#407 盲区 8）", () => {
  // 三条命中的命中 token（`[...arr].sort(...)`）与最近语句种类（ExpressionStatement）完全相同，
  // 只有语句**之上**不同：两条是 `if` 的 then 体（一条带花括号、一条不带），一条是裸语句。
  // 花括号只加作用域、不改变命中程序 ⇒ 两条 `if` 写法必须同键；`if` 体 vs 裸语句必须不同键。
  const src = [
    "const arr = [3, 1, 2];",
    "if (arr.length > 0) [...arr].sort((x, y) => x - y);",
    "if (arr.length > 0) { [...arr].sort((x, y) => x - y); }",
    "[...arr].sort((x, y) => x - y);",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 3, "探针本身必须命中三条写法（否则用例空转）");
  assert.ok(
    bare.hits.every((hit) => hit.text.includes("[...arr].sort")),
    "三条命中的首行必须都含 `[...arr].sort`：这是宽片段会同时覆盖三者的入口",
  );
  const keys = formKeysOf(bare.hits);
  assert.equal(
    keys.size,
    2,
    "`if` 体与裸语句是不同程序，形态键必须不同；花括号不是新形态，两条 `if` 写法必须同键" +
      `（实际：${[...keys].join(" / ")}）`,
  );
  assert.ok(
    [...keys].some((key) => key.includes("[ctx:if-then]")),
    `if 体必须进入形态键：${[...keys].join(" / ")}`,
  );
  assert.ok(
    [...keys].some((key) => key.includes("[ctx:bare]")),
    `裸语句必须与 if 体区分：${[...keys].join(" / ")}`,
  );

  // 收紧形态键后，命中级唯一性校验必须仍然有效：一条片段同时覆盖 if 体与裸语句 ⇒ 过宽 ⇒
  // 不放行任何命中（fail-closed）。不能因为「键更细」就把这条安全网绕过去。
  const applied = scanProbe(src, [
    { file: bare.file, snippet: "[...arr].sort", reason: "同时覆盖 if 体与裸语句的过宽片段" },
  ]);
  assert.equal(
    applied.hits.length,
    3,
    "同一片段同时覆盖 if 体与裸语句两种形态 ⇒ 过宽 ⇒ 不放行任何命中（fail-closed）",
  );
  assert.equal(applied.diagnostics.length, 1, "过宽片段必须产出诊断");
});

test("形态键区分 `yield*` 与 `yield`：`yield* [...x].sort()` 与 `yield [...x].sort()` 必须不同（#407 盲区 8）", () => {
  // `*` 不在命中节点（CallExpression）内，旧键的祖先链与命中 token 都看不到它：
  // `yield*` 把**可迭代对象的每个元素**逐个产出（这里是排序数组的三个元素），
  // `yield` 产出**整个排序数组**——两种程序。
  const src = [
    "const arr = [3, 1, 2];",
    "function* g1() { yield* [...arr].sort((x, y) => x - y); }",
    "function* g2() { yield [...arr].sort((x, y) => x - y); }",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 2, "探针本身必须命中两条写法（否则用例空转）");
  assert.ok(
    bare.hits.every((hit) => hit.text.includes("[...arr].sort")),
    "两条命中的首行必须都含 `[...arr].sort`：这是宽片段会同时覆盖两者的入口",
  );
  const keys = formKeysOf(bare.hits);
  assert.equal(
    keys.size,
    2,
    "`yield*`（逐元素产出）与 `yield`（产出整个排序数组）是不同程序，形态键必须不同" +
      `（实际：${[...keys].join(" / ")}）`,
  );
  assert.ok(
    [...keys].some((key) => key.includes("[yield:delegate]")),
    `yield* 委托必须显式进入形态键：${[...keys].join(" / ")}`,
  );
  assert.ok(
    [...keys].some((key) => key.includes("[yield:plain]")),
    `非委托 yield 必须与 yield* 区分：${[...keys].join(" / ")}`,
  );

  const applied = scanProbe(src, [
    { file: bare.file, snippet: "[...arr].sort", reason: "同时覆盖 yield* / yield 两种写法的过宽片段" },
  ]);
  assert.equal(applied.hits.length, 2, "两种写法都不得被同一条登记放行（fail-closed）");
  assert.equal(applied.diagnostics.length, 1, "过宽片段必须产出诊断");
});

test("形态键编码嵌套 yield 的委托链：外层 `yield*` 与 `yield` 也必须不同（#407 盲区 8）", () => {
  // 命中的直接外层是 `yield`（plain），差别在**更外层**的 `yield*`：`yield* (yield [...x].sort())`
  // 会把内层 yield 出来的排序数组逐元素再产出，`yield (yield ...)` 则产出整个数组。
  // 只编码最近一层 yield 会把两种程序合并 ⇒ 必须编码整条委托链（外→内）。
  const src = [
    "const arr = [3, 1, 2];",
    "function* g1() { yield* (yield [...arr].sort((x, y) => x - y)); }",
    "function* g2() { yield (yield [...arr].sort((x, y) => x - y)); }",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 2, "探针本身必须命中两条写法（否则用例空转）");
  const keys = formKeysOf(bare.hits);
  assert.equal(
    keys.size,
    2,
    "外层 yield* 与 yield 是不同程序，形态键必须不同" + `（实际：${[...keys].join(" / ")}）`,
  );
  assert.ok(
    [...keys].some((key) => key.includes("[yield:delegate>plain]")),
    `外层委托必须进入形态键：${[...keys].join(" / ")}`,
  );
  assert.ok(
    [...keys].some((key) => key.includes("[yield:plain>plain]")),
    `整条委托链必须编码：${[...keys].join(" / ")}`,
  );
});

test("形态键的控制流槽位覆盖 else / 循环体 / try / catch / finally（#407 盲区 8）", () => {
  // 一条源码里把各类控制流槽位各放一条命中，外加裸语句；槽位不同 ⇒ 每个槽位一个形态。
  // 这是「盲区 8 已修」的正面能力证明；`switch` case 体不在其中（仍为盲区，见文件头部）。
  const src = [
    "const arr = [3, 1, 2];",
    "function f(flag: boolean) {",
    "  if (flag) [...arr].sort((x, y) => x - y);",
    "  else [...arr].sort((x, y) => x - y);",
    "  for (const v of arr) [...arr].sort((x, y) => x - y);",
    "  for (const k in { a: 1 }) [...arr].sort((x, y) => x - y);",
    "  for (let i = 0; i < 1; i += 1) [...arr].sort((x, y) => x - y);",
    "  while (flag) [...arr].sort((x, y) => x - y);",
    "  do [...arr].sort((x, y) => x - y); while (flag);",
    "  try { [...arr].sort((x, y) => x - y); }",
    "  catch { [...arr].sort((x, y) => x - y); }",
    "  finally { [...arr].sort((x, y) => x - y); }",
    "  [...arr].sort((x, y) => x - y);",
    "}",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 11, "探针本身必须命中十一种控制流槽位各一条（否则用例空转）");
  const keys = formKeysOf(bare.hits);
  const expectedSlots = [
    "if-then",
    "if-else",
    "for-of-body",
    "for-in-body",
    "for-body",
    "while-body",
    "do-body",
    "try-block",
    "catch-block",
    "finally-block",
    "bare",
  ];
  assert.equal(
    keys.size,
    expectedSlots.length,
    "每个控制流槽位都必须是不同形态" + `（实际：${[...keys].join(" / ")}）`,
  );
  for (const slot of expectedSlots) {
    assert.ok(
      [...keys].some((key) => key.includes(`[ctx:${slot}]`)),
      `槽位 ${slot} 必须进入形态键：${[...keys].join(" / ")}`,
    );
  }

  const applied = scanProbe(src, [
    { file: bare.file, snippet: "[...arr].sort", reason: "同时覆盖十一种控制流槽位的过宽片段" },
  ]);
  assert.equal(applied.hits.length, 11, "过宽片段不得放行任何命中（fail-closed）");
  assert.equal(applied.diagnostics.length, 1, "过宽片段必须产出诊断");
});

// ---------- 登记路径与槽位口径（R409 评审 M1 / L1 / L2 / L3 / L4） ----------
//
// R409-M1：形态键变细之后，「同一文件里两条**首行文本相同**、分处不同控制流槽位」的命中彻底
//   无法登记——一条片段同时覆盖两种形态 ⇒ fail-closed；登记第二条片段也无济于事（两条片段都会
//   同时匹配两条命中）⇒ 该文件既不能一条放行、也不能两条放行。这相对旧形态键（两条同键）是
//   行为回退。修法：登记可附带**形态约束** `form`（形态键的子串，如 `[ctx:if-then]`），
//   一条登记只作用于被约束的形态；命中级唯一性校验仍然生效（约束后仍覆盖多种形态 ⇒ 仍 fail-closed）。
//
// R409-L1：多级槽位路径的**深度与顺序**、`else if` 的双段槽位，此前没有用例看守。
// R409-L2：槽位口径必须与「命中所在函数」一致——命中在嵌套函数体（箭头函数体 / 函数表达式体）内时，
//   槽位止于该函数边界，外层的 `if` / 循环 / `try` 不进入槽位。
// R409-L3：槽位只描述命中**语句所在**的控制流位置；条件式 / 初始化式 / iterable / 判别式里的命中
//   一律 `bare`（如实记入盲区 8）。
// R409-L4：残余 fail-open（`switch` case 体与裸语句同键）目前只有注释，用例在此固化。

test("登记可以绑定形态：同一首行文本的多形态命中用两条带 `form` 的登记放行（R409-M1 / #407）", () => {
  // 两条命中的**首行文本完全相同**（`[...arr].sort(...)`），只有控制流槽位不同（if 体 vs 裸语句）。
  const src = [
    "const arr = [3, 1, 2];",
    "if (arr.length > 0) [...arr].sort((x, y) => x - y);",
    "[...arr].sort((x, y) => x - y);",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 2, "探针本身必须命中两条写法（否则用例空转）");
  assert.equal(
    bare.hits[0].text,
    bare.hits[1].text,
    "两条命中的首行必须完全相同：这是「登记两条片段也救不了」的入口",
  );
  const keys = formKeysOf(bare.hits);
  assert.equal(keys.size, 2, "两条命中分处不同槽位 ⇒ 两种形态（这是 M1 的前提）");

  // (1) **不带**形态约束：一条片段同时覆盖两种形态 ⇒ 仍 fail-closed（不放行任何命中）+ 诊断。
  //     这条断言是 issue 验收的原始口径：「同时覆盖 ⇒ fail-closed 不放行」必须继续成立。
  const loose = scanProbe(src, [
    { file: bare.file, snippet: "[...arr].sort", reason: "无形态约束的过宽片段" },
  ]);
  assert.equal(
    loose.hits.length,
    2,
    "无形态约束时同时覆盖两种形态 ⇒ 仍须 fail-closed（不放行任何命中）",
  );
  assert.equal(loose.diagnostics.length, 1, "过宽片段必须产出诊断");

  // (2) 两条**带形态约束**的登记：各放行一种形态 ⇒ 两条命中都被放行、无诊断。
  //     这是 M1 的登记路径（同一 file + snippet，靠形态约束区分）。
  const bound = scanProbe(src, [
    { file: bare.file, snippet: "[...arr].sort", reason: "if 体里的遗留写法", form: "[ctx:if-then]" },
    { file: bare.file, snippet: "[...arr].sort", reason: "裸语句里的遗留写法", form: "[ctx:bare]" },
  ]);
  assert.equal(
    bound.hits.length,
    0,
    "两条带形态约束的登记必须各自放行对应形态（登记路径必须可行，不能只报诊断）",
  );
  assert.deepEqual(bound.diagnostics, [], "形态约束精确时不得产生过宽诊断");

  // (3) 形态约束**不得**变成绕过唯一性校验的后门：同一槽位、写法不同的两条命中（两种形态）
  //     即使带形态约束也必须 fail-closed。
  const sameSlotSrc = [
    "const arr = [3, 1, 2];",
    "if (arr.length > 0) [...arr].sort((x, y) => x - y);",
    "if (arr.length > 1) [...arr].reverse();",
    "",
  ].join("\n");
  const sameSlot = scanProbe(sameSlotSrc, []);
  assert.equal(sameSlot.hits.length, 2, "同槽位探针必须命中两条写法（否则用例空转）");
  const boundOverWide = scanProbe(sameSlotSrc, [
    { file: sameSlot.file, snippet: "[...arr]", reason: "同槽位两种写法", form: "[ctx:if-then]" },
  ]);
  assert.equal(
    boundOverWide.hits.length,
    2,
    "形态约束只排除别的槽位；同一约束下仍是多种形态 ⇒ 必须 fail-closed（不得走后门）",
  );
  assert.equal(boundOverWide.diagnostics.length, 1, "过宽片段必须产出诊断");
});

test("形态约束登记的加载期校验：`form` 必须非空，同 (file, snippet, form) 才算重复（R409-M1 / #407）", () => {
  assert.throws(
    () => validateAllowlist([{ file: "src/a.ts", snippet: "[...x]", reason: "空形态约束", form: "" }]),
    /form/,
    "空 form 必须抛错",
  );
  assert.throws(
    () => validateAllowlist([{ file: "src/a.ts", snippet: "[...x]", reason: "空白形态约束", form: "   " }]),
    /form/,
    "纯空白 form 必须抛错",
  );
  assert.throws(
    () => validateAllowlist([{ file: "src/a.ts", snippet: "[...x]", reason: "非字符串", form: 42 }]),
    /form/,
    "非字符串 form 必须抛错",
  );
  assert.doesNotThrow(
    () =>
      validateAllowlist([
        { file: "src/a.ts", snippet: "[...x]", reason: "if 体", form: "[ctx:if-then]" },
        { file: "src/a.ts", snippet: "[...x]", reason: "裸语句", form: "[ctx:bare]" },
      ]),
    "同一 file + snippet、形态约束不同的两条登记必须被接受（这正是 M1 的登记路径）",
  );
  assert.throws(
    () =>
      validateAllowlist([
        { file: "src/a.ts", snippet: "[...x]", reason: "重复一", form: "[ctx:bare]" },
        { file: "src/a.ts", snippet: "[...x]", reason: "重复二", form: "[ctx:bare]" },
      ]),
    /重复/,
    "同一 file + snippet + form 重复登记必须抛错",
  );
});

test("形态键的槽位路径：深度与顺序必须钉住（`try` 内嵌 `if` ⇒ `try-block>if-then`）（R409-L1 / #407）", () => {
  // 变异鉴别力：只保留最外层槽位（⇒ `try-block`）或顺序不反转（⇒ `if-then>try-block`）都必须变红。
  const src = [
    "const arr = [3, 1, 2];",
    "function f(flag: boolean) {",
    "  try {",
    "    if (flag) [...arr].sort((x, y) => x - y);",
    "  } catch { }",
    "}",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 1, "探针本身必须命中一条写法（否则用例空转）");
  const [key] = [...formKeysOf(bare.hits)];
  assert.ok(
    key.includes("[ctx:try-block>if-then]"),
    `槽位路径必须含两层且顺序为外→内（try 的块里再进 if 体）：${key}`,
  );
  assert.ok(
    !key.includes("[ctx:if-then>try-block]"),
    `槽位顺序必须外→内，不得反转：${key}`,
  );
});

test("形态键的槽位：`else if` 体与 `else` 体各自成形态（R409-L1 / #407）", () => {
  // `controlFlowSlotOf` 的自述「`else if` 与裸 `if` 不同键」此前无用例保护，这里钉住。
  // `else if` 链里：then 体 ⇒ `if-then`；`else if` 体 ⇒ `if-else>if-then`；末尾 `else` 体 ⇒
  // `if-else>if-else`（它既是内层 if 的 else、又是外层 if 的 else）。
  const src = [
    "const arr = [3, 1, 2];",
    "function f(a: boolean, b: boolean) {",
    "  if (a) { [...arr].sort((x, y) => x - y); }",
    "  else if (b) { [...arr].sort((x, y) => x - y); }",
    "  else { [...arr].sort((x, y) => x - y); }",
    "}",
    "function g(c: boolean) {",
    "  if (c) { [...arr].sort((x, y) => x - y); }",
    "  else { [...arr].sort((x, y) => x - y); }",
    "}",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 5, "探针本身必须命中五个分支各一条（否则用例空转）");
  const keys = [...formKeysOf(bare.hits)];
  assert.equal(
    formKeysOf(bare.hits).size,
    4,
    "四种分支位置必须是四种形态" + `（实际：${keys.join(" / ")}）`,
  );
  assert.ok(
    keys.some((key) => key.includes("[ctx:if-then]")),
    `if 体必须成形态：${keys.join(" / ")}`,
  );
  assert.ok(
    keys.some((key) => key.includes("[ctx:if-else>if-then]")),
    `else if 体必须带外层 else 槽位（两段路径）：${keys.join(" / ")}`,
  );
  assert.ok(
    keys.some((key) => key.includes("[ctx:if-else>if-else]")),
    `else if 链末尾的 else 体必须带两段 else 槽位：${keys.join(" / ")}`,
  );
  assert.ok(
    keys.some((key) => key.includes("[ctx:if-else]")),
    `普通 if/else 的 else 体必须成形态：${keys.join(" / ")}`,
  );
});

test("形态键的函数边界：命中在嵌套函数体内时槽位止于该函数（记为 bare）（R409-L1 / R409-L2 / #407）", () => {
  // 命中在 `if` 体里的**箭头函数体**内（块体与表达式体两种写法）：函数体内的命中与外层 `if`
  // 无关 ⇒ 槽位止于函数边界（bare）。此前实现从「最近语句」上溯，表达式体箭头的最近语句在函数
  // 之外 ⇒ 边界被穿过、外层 `if` 误入槽位。
  const src = [
    "const arr = [3, 1, 2];",
    "if (arr.length > 0) {",
    "  const f = () => { [...arr].sort((x, y) => x - y); };",
    "  const g = () => [...arr].sort((x, y) => x - y);",
    "}",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 2, "探针本身必须命中两条写法（否则用例空转）");
  const keys = [...formKeysOf(bare.hits)];
  assert.equal(formKeysOf(bare.hits).size, 2, "两条命中的祖先链不同 ⇒ 键不同" + `（实际：${keys.join(" / ")}）`);
  assert.ok(
    keys.every((key) => key.includes("[ctx:bare]")),
    `命中在函数体内 ⇒ 槽位止于函数边界（bare）：${keys.join(" / ")}`,
  );
  assert.ok(
    keys.every((key) => !key.includes("[ctx:if-then]")),
    `函数体外的 if 不得进入槽位：${keys.join(" / ")}`,
  );
});

test("形态键的槽位只描述语句所在位置：条件式 / 初始化式 / iterable / 判别式里的命中一律 bare（R409-L3 / #407）", () => {
  // 这些位置的命中不在任何「语句体」里 ⇒ 槽位恒为 bare（祖先链仍能区分它们，不是 fail-open，
  // 但标签失真）——如实记入文件头盲区 8。
  const src = [
    "const arr = [3, 1, 2];",
    "if ([...arr].sort((x, y) => x - y).length > 0) { }",
    "while ([...arr].sort((x, y) => x - y).length > 0) { break; }",
    "for (let i = [...arr].sort((x, y) => x - y).length; i < 1; i += 1) { }",
    "for (const v of [...arr].sort((x, y) => x - y)) { }",
    "switch ([...arr].sort((x, y) => x - y).length) { default: break; }",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 5, "探针本身必须命中五处条件式 / 初始化式 / iterable / 判别式（否则用例空转）");
  const keys = [...formKeysOf(bare.hits)];
  assert.ok(
    keys.every((key) => key.includes("[ctx:bare]")),
    `条件式 / 初始化式 / iterable / 判别式里的命中槽位一律 bare：${keys.join(" / ")}`,
  );
});

test("残余 fail-open 固化：`switch` case 体与裸语句目前同键，一条登记会同时放行（R409-L4 / #407）", () => {
  // `CaseClause` / `CaseBlock` 不是槽位 ⇒ case 体与裸语句同键 ⇒ 一条片段会同时放行两者。
  // 这是**已知的残余 fail-open**，如实登记在文件头盲区 8；此处固化现状，防止被无声改变
  // （要修必须显式改这条用例）。
  const src = [
    "const arr = [3, 1, 2];",
    "switch (arr.length) {",
    "  case 1:",
    "    [...arr].sort((x, y) => x - y);",
    "    break;",
    "}",
    "[...arr].sort((x, y) => x - y);",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 2, "探针本身必须命中两条写法（否则用例空转）");
  const keys = formKeysOf(bare.hits);
  assert.equal(
    keys.size,
    1,
    "`switch` case 体与裸语句目前同键（残余 fail-open，已登记为盲区）" + `（实际：${[...keys].join(" / ")}）`,
  );

  const applied = scanProbe(src, [
    { file: bare.file, snippet: "[...arr].sort", reason: "同键 ⇒ 一条登记同时放行" },
  ]);
  assert.equal(applied.hits.length, 0, "当前实现下确实会被同一条登记同时放行（固化的残余 fail-open）");
  assert.deepEqual(applied.diagnostics, [], "同键 ⇒ 不产生过宽诊断（残余 fail-open 的具体表现）");
});

// ---------- 形态约束未命中诊断与诊断文案（R409r2 评审 L1′ / L2′） ----------
//
// R409r2-L1′：登记带了 `form` 约束但**没匹配上任何形态**时，实现原本直接跳过 ⇒ 登记是**静默
//   no-op**（released=0 / remaining=1 / diagnostics=0）：用户看不到任何提示，误以为「登记生效了」。
//   修法：产出诊断（与「片段过宽」同风格：写明文件、片段、`form` 值、候选形态键）。
// R409r2-L2′：过宽诊断文案指向错方向——`snippet` 只能取命中首行（已经是最具体），真正能收紧的是
//   `form` 约束；两种场景（带 / 不带 `form`）的文案必须分开表述。

test("形态约束未命中任何形态 ⇒ 产出诊断（登记不能是静默 no-op）（R409r2-L1′ / #407）", () => {
  const src = ["const arr = [3, 1, 2];", "[...arr].sort((x, y) => x - y);", ""].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 1, "探针本身必须命中一条写法（否则用例空转）");

  // `form` 拼错（`if-thnn`）⇒ 约束没匹配上任何形态。
  const applied = scanProbe(src, [
    { file: bare.file, snippet: "[...arr].sort", reason: "拼错的形态约束", form: "[ctx:if-thnn]" },
  ]);
  assert.equal(applied.hits.length, 1, "形态约束没命中 ⇒ 不得放行任何命中");
  assert.equal(
    applied.diagnostics.length,
    1,
    "形态约束未命中必须产出诊断：否则登记是静默 no-op，用户看不出登记没生效",
  );
  assert.ok(
    applied.diagnostics[0].includes("[ctx:if-thnn]"),
    `诊断必须点名 form 的实际取值：${applied.diagnostics[0]}`,
  );
  assert.ok(
    applied.diagnostics[0].includes("[ctx:bare]"),
    `诊断必须列出候选形态键（便于照抄正确的 form）：${applied.diagnostics[0]}`,
  );
  assert.ok(
    applied.diagnostics[0].includes(bare.file),
    `诊断必须写明文件：${applied.diagnostics[0]}`,
  );
});

test("过宽诊断文案：无 `form` 说「片段过宽」并指向 `form`；带 `form` 说「把 form 写得更精确」（R409r2-L2′ / #407）", () => {
  const src = [
    "const arr = [3, 1, 2];",
    "if (arr.length > 0) [...arr].sort((x, y) => x - y);",
    "[...arr].sort((x, y) => x - y);",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 2, "探针本身必须命中两条写法（否则用例空转）");

  // (1) 不带 `form`：片段覆盖两种形态 ⇒ 「片段过宽」，并指路到 `form`（片段本身无法再收紧）。
  const loose = scanProbe(src, [
    { file: bare.file, snippet: "[...arr].sort", reason: "无形态约束的过宽片段" },
  ]);
  assert.equal(loose.diagnostics.length, 1, "过宽片段必须产出诊断");
  const looseText = loose.diagnostics[0];
  assert.ok(looseText.includes("片段过宽"), `无 form 的过宽诊断必须说「片段过宽」：${looseText}`);
  assert.ok(
    looseText.includes("收紧点在于形态"),
    `无 form 的过宽诊断必须说清收紧点在形态（片段已是最具体）：${looseText}`,
  );
  assert.ok(
    looseText.includes("form 形态约束分别登记"),
    `无 form 的过宽诊断必须指路到 form 形态约束：${looseText}`,
  );
  // 反向断言：收紧点**不在**片段 ⇒ 不得出现指错方向的措辞（R409r3-L1″：变异 M-I3 把无 form
  // 文案退回第 2 轮措辞、重新带上「请写得更具体」时，必须只有本用例变红）。
  assert.ok(
    !looseText.includes("请写得更具体"),
    `无 form 的过宽诊断不得说「请写得更具体」（片段已是最具体，收紧点在形态）：${looseText}`,
  );
  assert.ok(
    !looseText.includes("请把片段写得更具体"),
    `无 form 的过宽诊断不得说「请把片段写得更具体」（片段只能匹配命中首行，已是最具体）：${looseText}`,
  );

  // (2) 带 `form`：收紧点是 `form`（片段只能匹配命中首行、已是最具体）。
  const bound = scanProbe(src, [
    { file: bare.file, snippet: "[...arr].sort", reason: "形态约束过宽", form: "[ctx:" },
  ]);
  assert.equal(bound.diagnostics.length, 1, "形态约束过宽必须产出诊断");
  const boundText = bound.diagnostics[0];
  assert.ok(
    boundText.includes("form 约束写得更精确"),
    `带 form 的过宽诊断必须要求「把 form 约束写得更精确」：${boundText}`,
  );
  assert.ok(
    !boundText.includes("请把片段写得更具体"),
    `带 form 的过宽诊断不得再把责任推给片段（片段已是最具体）：${boundText}`,
  );
});

test("登记指向没有命中的文件 ⇒ 不产诊断、不影响放行结果（R409r3-L2″ / #407）", () => {
  // 文件头口径：「`form` 没匹配上」时产出诊断，但**该文件本身没有任何命中**时保持静默
  // （无法区分「登记写错」与「违规已修」）。这条早退此前无用例看守：变异 M-I4（去掉早退）
  // 会让每条登记在**别的文件**上都被当成「form 没命中」而误报诊断。
  const src = ["const arr = [3, 1, 2];", "[...arr].sort((x, y) => x - y);", ""].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 1, "探针本身必须命中一条写法（否则用例空转）");

  const applied = scanProbe(src, [
    {
      file: "src/never-scanned.ts",
      snippet: "[...arr].sort",
      reason: "指向另一个文件",
      form: "[ctx:bare]",
    },
  ]);
  assert.equal(applied.hits.length, 1, "别的文件的登记不得影响本文件的放行结果");
  assert.deepEqual(
    applied.diagnostics,
    [],
    "登记指向的文件没有命中 ⇒ 保持静默（不能误报「形态约束未命中」）",
  );
});

test("形态约束未命中的诊断：片段本身没命中时，候选形态键回退到该文件的全部命中（R409r3-L2″ / #407）", () => {
  // 片段本身没命中任何命中（片段也写错了）时，诊断里的「候选形态键」必须回退到该文件的**全部**
  // 命中形态键，而不是空列表（否则诊断失去用处）。变异 M-I5（去掉回退）必须让本用例变红。
  const src = [
    "const arr = [3, 1, 2];",
    "if (arr.length > 0) [...arr].sort((x, y) => x - y);",
    "[...arr].sort((x, y) => x - y);",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 2, "探针本身必须命中两条写法（否则用例空转）");
  const forms = [...formKeysOf(bare.hits)];
  assert.equal(forms.length, 2, "两条命中的形态键必须不同（否则本用例空转）");

  const applied = scanProbe(src, [
    { file: bare.file, snippet: "[...nothing-matches]", reason: "拼错的片段", form: "[ctx:bare]" },
  ]);
  assert.equal(applied.hits.length, 2, "没命中的登记不得放行任何命中");
  assert.equal(applied.diagnostics.length, 1, "形态约束未命中必须产出诊断");
  const diag = applied.diagnostics[0];
  assert.ok(diag.includes("候选形态键"), `诊断必须给出候选形态键：${diag}`);
  for (const form of forms) {
    assert.ok(
      diag.includes(form),
      `片段没命中时，候选形态键必须回退到该文件的全部命中形态键（${form}）：${diag}`,
    );
  }
});

test("形态键含祖先种类链：`return [...x].sort()` 与 `return`⏎`[...x].sort()` 必须不同（R397-L1/H1）", () => {
  // 命中**之外**的 ASI：前者的排序结果被 return（函数返回排序副本）；
  // 后者是 `return;` + 独立的表达式语句（函数返回 undefined，排序结果被丢弃）。
  // 两条命中的 token 序列 **完全相同**（都没有敏感处的换行），只有所在语法位置不同。
  const src = [
    "function first(arr: number[]) {",
    "  return [...arr].sort((x, y) => x - y);",
    "}",
    "function second(arr: number[]) {",
    "  return",
    "  [...arr].sort((x, y) => x - y);",
    "}",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 2, "探针本身必须命中两条写法（否则用例空转）");
  const keys = formKeysOf(bare.hits);
  assert.ok(
    [...keys].some((key) => key.startsWith("ReturnStatement ")),
    `命中所在语句种类必须进入祖先链：${[...keys].join(" / ")}`,
  );
  assert.ok(
    [...keys].some((key) => key.startsWith("ExpressionStatement ")),
    `ASI 换行后命中落在独立表达式语句上：${[...keys].join(" / ")}`,
  );
  assert.equal(
    keys.size,
    2,
    "返回排序结果 与 丢弃排序结果（函数返回 undefined）是不同程序，形态键必须不同",
  );

  const applied = scanProbe(src, [
    { file: bare.file, snippet: "[...arr].sort", reason: "同时覆盖「返回值 / 丢弃值」两种写法" },
  ]);
  assert.equal(applied.hits.length, 2, "两种写法都不得被同一条登记放行（fail-closed）");
  assert.equal(applied.diagnostics.length, 1, "过宽片段必须产出诊断");
});

test("形态键含祖先种类链：`console.log([...x].sort())` 与裸 `[...x].sort()` 必须不同（R397-M1）", () => {
  // 值被使用 vs 被丢弃：命中 token 相同，只有直接父节点不同
  // （`ExpressionStatement>CallExpression` vs `ExpressionStatement`）。
  const src = [
    "const arr = [3, 1, 2];",
    "console.log([...arr].sort((x, y) => x - y));",
    "[...arr].sort((x, y) => x - y);",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 2, "探针本身必须命中两条写法（否则用例空转）");
  const keys = formKeysOf(bare.hits);
  assert.ok(
    [...keys].some((key) => key.startsWith("ExpressionStatement>CallExpression ")),
    `实参位置的命中必须体现在祖先链里：${[...keys].join(" / ")}`,
  );
  assert.equal(
    keys.size,
    2,
    "排序结果被 console.log 使用 vs 被丢弃是不同程序，形态键必须不同（丢直接父节点 ⇒ 同键）",
  );

  const applied = scanProbe(src, [
    { file: bare.file, snippet: "[...arr].sort", reason: "同时覆盖「结果被使用 / 被丢弃」两种写法" },
  ]);
  assert.equal(applied.hits.length, 2, "两种写法都不得被同一条登记放行（fail-closed）");
  assert.equal(applied.diagnostics.length, 1, "过宽片段必须产出诊断");
});

test("形态键不把同名属性名当关键字：`obj.async(x)` 与 `obj.async`⏎`(x)` 必须是同一形态（R397-L1 评审 L1）", () => {
  // `async` 在这里是**属性名**（`Identifier`，不是 `AsyncKeyword`），换行不改变程序
  // （调用可以跨行延续）⇒ 标记不得插入；否则同一程序被拆成两种形态（方向是 fail-closed，
  // 但会把一条合法登记判成「过宽」）。
  const src = [
    "const arr = [3, 1, 2];",
    "const a = [...arr].sort((x, y) => obj.async(x));",
    "const b = [...arr].sort((x, y) => obj.async",
    "  (x));",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 2, "探针本身必须命中两条写法（否则用例空转）");
  assert.equal(
    formKeysOf(bare.hits).size,
    1,
    "`obj.async(x)` 与 `obj.async`⏎`(x)` 是同一程序：同名属性名不是受限产生式关键字，不得插 `⏎`",
  );

  const applied = scanProbe(src, [
    { file: bare.file, snippet: "[...arr].sort", reason: "同一形态的合法例外" },
  ]);
  assert.equal(applied.hits.length, 0, "同一形态的一条登记应放行两者（标记不得误插）");
  assert.deepEqual(applied.diagnostics, [], "同一形态不得被诊断成「片段过宽」");
});

test("形态键保留 ASI：回调里的 `async function f(){}` 与 `async`⏎`function f(){}` 必须不同（R397-M2）", () => {
  // `async function f(){}` 里 `async` 是关键字 token（`AsyncKeyword`）；ASI 写法
  // `async`⏎`function f(){}` 里 TS 把 `async` 发成 **`Identifier`**，只按关键字种类判会漏掉 ⇒
  // 两种程序同键、一条登记同时放行（R397-M2）。两种写法都在 sort 回调里 ⇒ 边界在命中 token 区间
  // **内部**，应当插 `⏎`。
  const src = [
    "const arr = [3, 1, 2];",
    "const a = [...arr].sort((x, y) => { async function f() {} return 0; });",
    "const b = [...arr].sort((x, y) => { async",
    "  function f() {} return 0; });",
    "",
  ].join("\n");

  const bare = scanProbe(src, []);
  assert.equal(bare.hits.length, 2, "探针本身必须命中两条写法（否则用例空转）");
  assert.ok(
    bare.hits.every((hit) => hit.text.includes("[...arr].sort")),
    "两条命中的首行必须都含 `[...arr].sort`：这是宽片段会同时覆盖两者的入口",
  );
  const keys = formKeysOf(bare.hits);
  assert.ok(
    [...keys].some((key) => key.includes("⏎")),
    `ASI 写法里的 Identifier("async") 之后必须插 \`⏎\`（否则两种程序同键 ⇒ fail-open）：${[...keys].join(" / ")}`,
  );
  assert.equal(
    keys.size,
    2,
    "`async function f(){}`（异步函数）与 `async`⏎`function f(){}`（名字为 async 的语句 + 普通函数声明）" +
      "是不同程序，形态键必须不同（删掉 Identifier 关键字分支 ⇒ 同键 ⇒ fail-open）",
  );

  const applied = scanProbe(src, [
    { file: bare.file, snippet: "[...arr].sort", reason: "同时覆盖两种 async ASI 语义的过宽片段" },
  ]);
  assert.equal(applied.hits.length, 2, "两种写法都不得被同一条登记放行（fail-closed）");
  assert.equal(applied.diagnostics.length, 1, "过宽片段必须产出诊断");
});

test("形态键跳过语义透明包装：括号 / `as` / `return (`⏎`…)` 与裸写法属同一形态（R397-L4）", () => {
  // 包装只改写法不改值：`([...arr].sort(...))`、`(...) as number[]` 与裸调用是同一程序；
  // 若包装节点进入祖先链，同一程序会被拆成两种形态，合法登记被误判「过宽」（误拒）。
  const varProbe = [
    "const arr = [3, 1, 2];",
    "const a = ([...arr].sort((x, y) => x - y));",
    "const b = [...arr].sort((x, y) => x - y);",
    "const c = ([...arr].sort((x, y) => x - y)) as number[];",
    "",
  ].join("\n");

  const varBare = scanProbe(varProbe, []);
  assert.equal(varBare.hits.length, 3, "括号 / as 探针必须命中三条写法（否则用例空转）");
  assert.equal(
    formKeysOf(varBare.hits).size,
    1,
    "括号 / `as` 包装不改变程序：三条写法必须同键（包装进祖先链会拆成多种形态 ⇒ 误拒）",
  );
  const varApplied = scanProbe(varProbe, [
    { file: varBare.file, snippet: "[...arr].sort", reason: "同一形态（带透明包装）的合法例外" },
  ]);
  assert.equal(varApplied.hits.length, 0, "同一形态的一条登记必须放行三条写法");
  assert.deepEqual(varApplied.diagnostics, [], "透明包装不得被诊断成「片段过宽」");

  // `return (`⏎hit⏎`)` 与 `return hit`：括号跨行 + 换行在括号内，仍是同一程序。
  const returnProbe = [
    "function f(items: number[]) {",
    "  return (",
    "    [...items].sort((x, y) => x - y)",
    "  );",
    "}",
    "function g(items: number[]) {",
    "  return [...items].sort((x, y) => x - y);",
    "}",
    "",
  ].join("\n");

  const returnBare = scanProbe(returnProbe, []);
  assert.equal(returnBare.hits.length, 2, "return 括号探针必须命中两条写法（否则用例空转）");
  assert.equal(
    formKeysOf(returnBare.hits).size,
    1,
    "`return (`⏎hit⏎`)` 与 `return hit` 是同一程序：括号与换行都不得改变形态键",
  );
  const returnApplied = scanProbe(returnProbe, [
    { file: returnBare.file, snippet: "[...items].sort", reason: "同一形态（return 括号）的合法例外" },
  ]);
  assert.equal(returnApplied.hits.length, 0, "同一形态的一条登记必须放行两条写法");
  assert.deepEqual(returnApplied.diagnostics, [], "return 括号不得被诊断成「片段过宽」");
});

test("节点种类名取枚举首个声明（正名），不随反向映射的别名漂移（R397-L6）", () => {
  // 反向映射会被后声明的别名覆盖（`FirstStatement` / `LastFutureReservedWord` / 弃用名
  // `AssertClause`）⇒ 形态键里的种类名必须取枚举首个声明的正名，否则键会随 TS 版本漂移。
  assert.equal(syntaxKindNameOf(ts.SyntaxKind.VariableStatement), "VariableStatement");
  assert.equal(syntaxKindNameOf(ts.SyntaxKind.YieldKeyword), "YieldKeyword");
  assert.equal(syntaxKindNameOf(ts.SyntaxKind.OpenBraceToken), "OpenBraceToken");
  assert.equal(syntaxKindNameOf(ts.SyntaxKind.ImportAttributes), "ImportAttributes");
  assert.equal(syntaxKindNameOf(ts.SyntaxKind.ImportAttribute), "ImportAttribute");
  assert.equal(syntaxKindNameOf(ts.SyntaxKind.ExpressionStatement), "ExpressionStatement");
  assert.ok(
    [...SYNTAX_KIND_NAMES.values()].every((name) => !/^(First|Last)/.test(name)),
    "种类名里不得出现区间别名（First* / Last*）",
  );
});

