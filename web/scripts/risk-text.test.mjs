import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import ts from "typescript";
import { riskText } from "../src/features/review/riskText.ts";

/**
 * #11 AC3「队列条 / 复核页展示 risk 数值」的确定性覆盖。
 *
 * 两处徽标原本各自内联 `Math.round(risk * 100)`：数值确实渲染了，但没有测试
 * 钉住「哪一档 risk 渲染成什么文本」。这里把口径收进纯函数 riskText()，
 * 用不同风险值断言渲染差异，再用**AST 结构守卫**确认两个组件的风险徽标把各自条目的
 * risk 喂给它（防止退回内联常量 / Math.round）。
 *
 * 结构守卫的能力边界见下方「结构守卫」注释块：它是 AST 判定，**不覆盖注释与死代码**。
 */

test("riskText renders the rounded percentage text for distinct risk values", () => {
  const cases = [
    [0, "0"],
    [0.07, "7"],
    [0.42, "42"],
    [1, "100"],
  ];
  for (const [risk, expected] of cases) {
    assert.equal(riskText(risk), expected, `risk=${risk} 应渲染为 ${expected}`);
  }
  // 不同风险值必须得到不同文本，而不是同一串常量。
  assert.equal(
    new Set(cases.map(([risk]) => riskText(risk))).size,
    cases.length,
    "0 / 7 / 42 / 100 必须是四种不同文本",
  );
});

test("riskText keeps the existing Math.round half-up rounding", () => {
  // 口径以改动前的 Math.round(risk * 100) 为准，不在这里调整舍入规则。
  assert.equal(riskText(0.424), "42");
  assert.equal(riskText(0.425), "43", "既有 Math.round(0.425 * 100) === 43");
  assert.equal(riskText(0.426), "43");
  assert.equal(riskText(0.125), "13");
  assert.equal(riskText(0.0004), "0");
  assert.equal(riskText(0.999), "100");
});

test("riskText keeps the existing rendering for non-finite input", () => {
  // 既有 JSX 直接渲染 Math.round(...) 的结果：NaN → "NaN"，Infinity → "Infinity"。
  // 这里只钉住既有行为，不新增兜底文案（那会变成新的产品口径）。
  assert.equal(riskText(NaN), "NaN");
  assert.equal(riskText(Infinity), "Infinity");
  assert.equal(riskText(-Infinity), "-Infinity");
});

// ---------- 结构守卫（AST 判定；#360 取代「正则 + 400 字符窗口」；#377 收紧「渲染位置」；#385 补漏） ----------
//
// 目标没变：复核页 / 队列条的**风险徽标**必须把**当前条目自己的 risk** 交给 riskText() 渲染，
// 不得退回内联常量或 Math.round。
//
// 判定口径：
//   1) 用 TypeScript AST 定位风险徽标渲染点（className 按**空白切片后精确比较**类名）：
//      - ReviewPage.tsx：类名切片里含 `rv-risk` 的 JSX 元素；
//      - QueueBar.tsx：类名切片里含 `conf-badge` 且子树渲染了 t("风险") 的 JSX 元素。
//      （`rv-risk-note` 这类**前缀同名**类不再算徽标 → 改名会响亮变红。）
//      className 接受字符串字面量 / `{"..."}` 包裹的字面量 / 全字面量拼接 / 无插值模板；
//      含动态部分的表达式无法静态识别 → 报「找不到徽标」（fail-closed，#385 F385-05）。
//   2) 徽标内必须存在 `riskText(<表达式>)`，且实参**解析回**条目路径（`item.risk` / `cur.risk`）。
//      只接受不改变求值的包装与绑定：
//        - 多层括号 / `as` / `<T>` 断言 / `!` / `satisfies`；
//        - 本地别名 `const r = item.risk; riskText(r)`（可链式，作用域取最近的块）；
//          该别名若在作用域内**被再次赋值**（`r = 0` / `r++` / `for (r of …)` /
//          解构赋值 `({ r } = x)` / `[r] = x` / `for ({ r } of …)` / `for ([r] of …)`），
//          不信任 → 判红（#377 R371-03、#385 F385-03、#394 F391-02）；
//          嵌套的**同名新绑定**（函数参数、块内 `let`/`const`/`function`/`class` 声明及其解构声明、
//          `for`/`for-of`/`for-in` 头部的 `let`/`const`（含解构）、`catch (r)` /
//          `catch ({ r })`）是另一个变量，里面的赋值不算外层别名被赋值（#385 F385-02、
//          #394 F391-03、#400 R400-M2/L2）；块级 `var` **不是**新绑定（函数作用域），
//          同一 `var` 绑定的赋值仍判红；`var r = 0` 再声明并带初始化式判红，**唯一例外**是
//          「别名声明与再声明的初始化式都是无副作用字面量且逐字文本相同」（#416 窄口，
//          同文本 ⇒ 同值；字面量别名本身解析不回条目路径，所以放宽不会 fail-open）
//          （#394 F391-01、#400 R400-L1、#416）；
//        - 块内同名 `function r() {}` / `class r {}` 是**块级**绑定：块内对 r 的引用
//          （**不论声明在引用之前还是之后**）都指向它，不解析成外层别名；块外引用仍解析
//          外层别名（#406 R403-R1；函数声明在块内 hoist，class 在声明前是 TDZ）；
//        - 立即调用的函数里的同名裸参数（`((r) => riskText(r))(r)`）：实参可解析回条目路径、
//          且参数未在函数体内被再次赋值时，按对应实参解析（#406 R403-R4）；实参解析不出来 /
//          参数被重新赋值 / 非立即调用时仍不算证据（#400 R400-L2 的口径）；
//        - `item["risk"]`（字符串下标等价于点访问）；
//        - `item?.risk ?? 0`（外层已有 `item.risk !== undefined` 守卫，等价写法）。
//      解析不出来的实参（字面量、计算式、别的属性、未知标识符）一律算回归。
//   3) **只有「徽标的 JSX 渲染位置」上的调用才算证据**（#377 R371-02）：
//      从调用向上走，只允许**保值**的步骤（括号 / as / <T> / ! / satisfies / return 语句 /
//      块 / 立即调用的函数表达式 / 字符串的 `.toString()` / 唯一插值且无静态文本的模板），
//      到达的 `JsxExpression` 必须挂在徽标元素上（**不能**是某个 `JsxAttribute` 的值），
//      且容器到徽标之间的每个 `JsxExpression` 都必须**直接**包住被渲染的子树。
//      属性值 / 二元表达式（`&&` / `||` / `??`）/ 逗号表达式 / 三元 / `void` / 实参位置
//      **一律不算证据**；「外层丢弃 + 嵌套容器」同样不算（#385 F385-01）。
//   4) 徽标内不得出现 `Math.round(...item.risk...)`。
//   5) **每个徽标各自都要有证据**（#377 R371-06）：徽标有两个时，第二个渲常量同样会红。
//
// 为什么必须是 AST（#360 R1/R2）：注释是 trivia、不是语法节点，所以「渲染常量 42、原调用留在
// 注释里」不会再被当成证据（旧的正则 + 窗口写法会绿）；反过来 AST 不看格式，多一层括号 /
// 换行 / 本地别名都不会误红（旧写法会红）。
//
// 已知边界（别把守卫当完备证明）：
//   - **不覆盖注释**：注释里的 riskText(...) / Math.round(...) 既不算证据、也不会误报；
//   - **渲染位置之外一律不算证据**：`cond && riskText(item.risk)`、`(riskText(x), 42)`、
//     `void riskText(x)`、`data-risk={riskText(x)}` 都会让徽标缺证据 → 变红。
//     徽标里请**直接渲染** `riskText(item.risk)`，不要用条件表达式或逗号包一层；
//   - 渲染位置要求整条路径都在求值路径上：容器与徽标之间的每个 `JsxExpression` 都必须直接
//     包住被渲染的子树。因此「**任何丢弃外层值的复合表达式 + 嵌套容器**」都会红：
//     `{cond && <b>{riskText(x)}</b>}`、`{(cond && <b>{riskText(x)}</b>), 42}`、
//     `{cond ? <b>{riskText(x)}</b> : 42}`（#385 F385-01；旧实现只查第一个容器 → 曾漏检）；
//   - 模板字符串只接受「唯一插值、无静态文本」的等价包裹（`` `${riskText(x)}` ``）；
//     带静态文本 / 多插值的模板属**未登记**写法，会响亮变红（fail-closed，按需显式登记）；
//   - 不解析非**立即调用**的跨函数别名、跨文件导出、作为**别名初始化式**的解构声明
//     （`const { risk } = item`）与 `this.x` 形态（解构声明仅用于**同名遮蔽建模**，见第 2 条）；
//   - 别名解析只查**初始化式**：别名在作用域内被再次赋值（`r = 0` / `r++` / `for (r of …)` /
//     解构赋值 `({ r } = x)` / `[r] = x` / `for ({ r } of …)` / `for ([r] of …)`）时判红
//     （#385 F385-03、#394 F391-02）；嵌套的**同名新绑定**（函数参数、块内
//     `let`/`const`/`function`/`class` 声明及其解构声明、`for`/`for-of`/`for-in` 头部的
//     `let`/`const`（含解构）、`catch (r)` / `catch ({ r })`）是另一个变量，里面的赋值
//     不算外层别名被赋值（#385 F385-02、#394 F391-03、#400 R400-M2/L2）；
//     块级 `var` 不是新绑定，同一 `var` 绑定的赋值仍判红，`var r = 0` 再声明并带
//     初始化式同样判红（#394 F391-01、#400 R400-L1）；**唯一放宽**是 #416 的可证安全窄口：
//     别名声明与再声明的初始化式都是无副作用字面量且**逐字文本相同**（`0` / `"x"` / `true` /
//     `null` / 无插值模板）——两侧求值都不读绑定、不调代码，同文本 ⇒ 同值；且字面量初始化的
//     别名解析不回条目路径（`pathOf` 对字面量返回 null），徽标仍会以「实参没解析回条目 risk」
//     判红，所以放宽不会 fail-open。非字面量即使文本相同（`var r = f(); var r = f();` /
//     `var r = item.risk; var r = item.risk;` / 含插值模板）仍判红（#406 评审 F-1）；
//   - 实参判定是**路径文本**匹配：形如 `item.risk` 即通过，不追 `item` 本身从哪来
//     （局部遮蔽成对象字面量同样通过；这是旧写法的同一盲区，不是本次新引入的）；
//   - 不认 `riskText` 自身的别名 / 命名空间导入（`import { riskText as rt }`、`R.riskText(...)`），
//     这类改写会让守卫变红（响亮失败）——**导入守卫与调用守卫口径一致**（都不接受别名）；
//   - 文件内重定义 `riskText`（函数 / 类 / 参数 / 解构声明 / catch 绑定，遮蔽导入）不算证据，
//     会被单独判红。
//   - 调用侧绑定解析只认**同块变量声明**、块级 `function`/`class` 声明与立即调用函数的裸参数：
//     块内同名 `function r(){}` / `class r {}` **所在块内**的同名引用（不论声明在引用之前
//     还是之后）都指向块级绑定，不再解析成外层别名；块外引用仍按外层别名判定
//     （#406 R403-R1）。立即调用 `((r) => riskText(r))(r)` 在实参可解析、参数未被重新赋值时
//     按实参解析（#406 R403-R4）；解构参数 / rest 参数不做透传。
//   - 已知的**误红**边界（fail-closed 侧的代价，改代码时可据此判断该不该动守卫）：
//     同一作用域里**重复 `var` 声明**且初始化式不是「同文本字面量」时仍会误红——守卫
//     **不追踪两次声明之间的值变化**（基对象被改写 / 基名被块级绑定遮蔽 / 基名被重新赋值，
//     取值**可能**变，重新赋值后也可能恰好相同），为避免 fail-open 一律按「覆盖别名」判红
//     （#406 评审 F-1；有意保留的 fail-closed 代价）。#416 只放宽「两侧都是无副作用字面量
//     且逐字文本相同」这一窄口；`var r = item.risk; var r = item.risk;`（非字面量）**仍有
//     意误红**，本次不扩大放宽范围。
//     另外：即使字面量窄口生效，`var r = 0; var r = 0; riskText(r)` 在**徽标整体**上仍然判红
//     （实参 `r` 是常量，解析不回条目 risk）——这是正确的 fail-closed 结果，不是误红；
//     放宽只在「是否算覆盖别名」这一层可观测。
//     非立即调用函数里的同名参数（回调）仍一律不算证据（#400 R400-L2 的口径）。
//   - 徽标定位依赖 `rv-risk` + `conf-badge` / `t("风险")` 这两个渲染标记（按类名切片精确比较）；
//     改名会让守卫变红（响亮失败），请连同本守卫一起更新。
//
// ---------- R371-01 登记：这是有意为之的强断言（工程债仍在） ----------
//
// #371 把 40 行正则守卫换成了自研微型静态分析器（+632/−39，其中约 281 行分析器 +
// 185 行分析器自检），只为了钉住两个调用点；评审（artifacts/iterations/review-371.md
// R371-01）认为体量失衡，并给了 ≈90 行的收缩方案。**#377 有意不重写分析器**——收缩方案会
// 放弃别名 / `as` / 下标 / IIFE 包装等已支持的等价写法，属于产品口径决策，本轮不自行决定。
// 因此这里的分析器是**有意为之的强断言**：宁可响亮变红，也不放过「徽标渲染常量」的退化。
//
// 维护边界（下次碰这个文件前先读）：
//   - 判定对象只有两个徽标渲染点；新写法若不被接受，会以「徽标缺证据」的明确信息变红，
//     请在「判定口径」第 2 条**显式登记**支持的写法，而不是在分析器里随手加分支；
//   - 分析器**只增不删**：每加一条判定分支，都要同时加一条负向探针（必须变红）与一条
//     等价写法探针（不得误红），否则无法证明新分支没有把合法写法判红；
//   - 本文件是纯测试文件：不进 tsconfig include（`["src"]`）、不进 build 图、零运行时成本；
//   - R371-01 的工程债（分析器体量 vs 被测体量）**仍然存在**，未在 #377 偿还。

const RISK_LABEL_TEXT = "风险";

/** 解析 TSX 源码。守卫只读 AST；注释是 trivia，天然不参与匹配。 */
function parseSource(file, src) {
  return ts.createSourceFile(file, src, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
}

/** 节点起始行号（1-based），用于把违规指到具体位置。 */
const lineOf = (sf, node) => sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1;

/** 去掉不改变求值的包装：括号 / `as` / `<T>` 断言 / `!` / `satisfies`。 */
function unwrapExpression(expression) {
  let node = expression;
  while (
    node &&
    (ts.isParenthesizedExpression(node) ||
      ts.isAsExpression(node) ||
      ts.isTypeAssertionExpression(node) ||
      ts.isNonNullExpression(node) ||
      ts.isSatisfiesExpression(node))
  ) {
    node = node.expression;
  }
  return node;
}

/** 不改变求值结果的包装节点（括号 / `as` / `<T>` 断言 / `!` / `satisfies`）。 */
const VALUE_PRESERVING_KINDS = new Set([
  ts.SyntaxKind.ParenthesizedExpression,
  ts.SyntaxKind.AsExpression,
  ts.SyntaxKind.TypeAssertionExpression,
  ts.SyntaxKind.NonNullExpression,
  ts.SyntaxKind.SatisfiesExpression,
]);

/**
 * 向上跳过不改变求值的包装（括号 / `as` / `<T>` 断言 / `!` / `satisfies`），
 * 返回最外层包装节点。
 */
function outerWrapper(node) {
  let current = node;
  for (;;) {
    const parent = current.parent;
    if (!parent) return current;
    if (VALUE_PRESERVING_KINDS.has(parent.kind) && parent.expression === current) {
      current = parent;
      continue;
    }
    return current;
  }
}

/** 去掉括号后的**被调用者**（用来判断是不是立即调用的函数表达式）。 */
function calleeOf(call) {
  let node = call.expression;
  while (
    node &&
    (ts.isParenthesizedExpression(node) ||
      ts.isAsExpression(node) ||
      ts.isTypeAssertionExpression(node) ||
      ts.isNonNullExpression(node) ||
      ts.isSatisfiesExpression(node))
  ) {
    node = node.expression;
  }
  return node;
}

/**
 * `child` → `parent` 这一步是否**保值**（parent 的值就是 child 的值）。
 *
 * 允许：括号 / as / <T> / ! / satisfies、return 语句、块、**立即调用**的函数表达式
 * （`(() => { return riskText(x); })()`）、字符串上的 `.toString()`、唯一插值且无静态文本的
 * 模板字符串（`` `${riskText(x)}` ``）。
 * 不允许：逗号表达式、二元运算符（`&&` / `||` / `??`）、`void`、表达式语句、函数实参
 * ——这些位置里 riskText(...) 的**结果被丢掉**，徽标渲染的不是它。
 */
function isValuePreserving(parent, child) {
  if (VALUE_PRESERVING_KINDS.has(parent.kind) && parent.expression === child) return true;
  if (ts.isReturnStatement(parent)) return true;
  if (ts.isBlock(parent)) return true;
  if (ts.isArrowFunction(parent) || ts.isFunctionExpression(parent)) {
    // 必须是**立即调用**的函数表达式：它的返回值就是被渲染出来的值
    const outer = outerWrapper(parent);
    const call = outer.parent;
    return Boolean(call) && ts.isCallExpression(call) && calleeOf(call) === parent;
  }
  if (ts.isCallExpression(parent)) {
    // `.toString()` 不改变渲染出的文本（riskText 一定返回字符串）
    if (
      ts.isPropertyAccessExpression(parent.expression) &&
      parent.expression.name.text === "toString" &&
      parent.expression === child
    ) {
      return true;
    }
    if (parent.expression === child) {
      // 立即调用：调用结果就是函数体的返回值
      const callee = calleeOf(parent);
      return ts.isArrowFunction(callee) || ts.isFunctionExpression(callee);
    }
    return false;
  }
  if (ts.isPropertyAccessExpression(parent) && parent.expression === child) {
    return parent.name.text === "toString";
  }
  if (ts.isTemplateSpan(parent) && parent.expression === child) {
    // 模板字符串只接受「唯一插值、无静态文本」的等价包裹：`${riskText(x)}` 与直接渲染一致。
    // 带静态文本 / 多插值的模板属未登记写法（保守判红，见文件头「已知边界」）。
    const template = parent.parent;
    return (
      ts.isTemplateExpression(template) &&
      template.templateSpans.length === 1 &&
      template.head.text === "" &&
      parent.literal.text === ""
    );
  }
  if (ts.isTemplateExpression(parent)) {
    return parent.templateSpans.length === 1 && parent.templateSpans[0] === child;
  }
  return false;
}

/**
 * 判定一个 `riskText(...)` 调用是否处在**徽标的 JSX 渲染位置**（#377 R371-02）。
 *
 * 从调用向上走，只允许**保值**的步骤；走到 `JsxExpression` 后再确认它**不在任何属性里**
 * 且确实落在徽标元素上。
 * 属性值 / 二元表达式 / 逗号表达式 / `void` / 实参位置一律返回 null（不算证据）。
 *
 * 注意：容器到徽标之间的每个 `JsxExpression` 都必须**直接**包住被渲染的子树。否则
 * `{cond && <b>{riskText(x)}</b>}` 这类「调用在嵌套元素里、外层把嵌套元素的值丢掉」的形态
 * 会被误当成证据（#385 F385-01）。
 *
 * @param {ts.CallExpression} call
 * @param {ts.JsxElement} badge 徽标元素（搜索的子树根）
 * @returns {ts.JsxExpression | null}
 */
function renderPositionOf(call, badge) {
  let node = call;
  for (;;) {
    const parent = node.parent;
    if (!parent) return null;
    if (ts.isJsxAttribute(parent)) return null; // 属性值不是可见文本
    if (ts.isJsxExpression(parent) && parent.expression === node) {
      // 到达 JSX 表达式容器：确认它不在属性里、且确实落在徽标元素上
      return reachesBadgeWithoutAttribute(parent, badge) ? parent : null;
    }
    if (!isValuePreserving(parent, node)) return null;
    node = parent;
  }
}

/** JSX 子节点是否作为 parent（JsxElement / JsxFragment）的 children 被**渲染**。 */
function isRenderedJsxChild(parent, child) {
  return (
    (ts.isJsxElement(parent) || ts.isJsxFragment(parent)) && parent.children.includes(child)
  );
}

/** 从 JSX 容器往上走到徽标元素；沿途必须一直留在求值路径上，且不能经过属性（属性值不可见）。 */
function reachesBadgeWithoutAttribute(container, badge) {
  let node = container;
  while (node && node !== badge) {
    const parent = node.parent;
    if (!parent) return false;
    if (ts.isJsxAttribute(parent)) return false;
    // 1) 作为 JSX 元素的 children 被渲染：`<b>{riskText(x)}</b>` 里的 `<b>`；
    if (isRenderedJsxChild(parent, node)) {
      node = parent;
      continue;
    }
    // 2) 直接作为 JSX 表达式容器的 expression：`{<b>…</b>}`；
    //    外层丢弃（`{cond && <b>…</b>}` 的二元表达式、逗号 / 三元）不在这一步，会被 3) 拒绝。
    if (ts.isJsxExpression(parent)) {
      if (parent.expression !== node) return false; // #385 F385-01
      node = parent;
      continue;
    }
    // 3) 其余中间节点也必须是保值包装（括号 / as / ! / satisfies / 立即调用…），否则值被外层丢掉。
    if (!isValuePreserving(parent, node)) return false;
    node = parent;
  }
  return node === badge;
}

/** 语句容器（SourceFile / Block / ModuleBlock / CaseBlock）的语句列表；其它节点返回 null。 */
function statementListsOf(node) {
  if (ts.isSourceFile(node) || ts.isBlock(node) || ts.isModuleBlock(node)) {
    return [node.statements];
  }
  if (ts.isCaseBlock(node)) return node.clauses.map((clause) => clause.statements);
  return null;
}

/** 语句容器里这一条声明是否把 name 绑成**块级** function / class 绑定（#406 R403-R1）。 */
function statementBindsName(statement, name) {
  return (
    (ts.isFunctionDeclaration(statement) || ts.isClassDeclaration(statement)) &&
    statement.name?.text === name
  );
}

/**
 * 直接参数绑定在**立即调用**的函数上时，返回对应的调用实参；否则 null（#406 R403-R4）。
 *
 * 只处理裸标识符参数：`((r) => riskText(r))(r)` 里的 `r` 就是外层别名，而
 * `((r) => riskText(r))(42)` 里的是 42。参数 / 实参之外的解构、rest 参数不建模
 * （继续按「内层绑定不是证据」处理，方向 fail-closed）。
 */
function parameterArgumentOf(fn, name) {
  const index = fn.parameters.findIndex(
    (parameter) =>
      ts.isIdentifier(parameter.name) &&
      parameter.name.text === name &&
      !parameter.dotDotDotToken,
  );
  if (index < 0) return null;
  const outer = outerWrapper(fn);
  const call = outer.parent;
  if (!call || !ts.isCallExpression(call) || calleeOf(call) !== fn) return null;
  return call.arguments[index] ?? null;
}

/**
 * 从使用点向外找**最近的**同名 `const` / `let` 绑定。
 * 只处理同块内、声明位置在前的变量声明；同名 function / class 声明（块级绑定）会挡住
 * 向外查找（#406 R403-R1）；立即调用函数的同名参数解析到对应实参（#406 R403-R4）；
 * 其它没有绑定的情况（import / 非立即调用的参数）返回 null。
 *
 * `reassigned` = 该绑定在所在作用域内**被再次赋值**（`r = 0` / `r++` …）：
 * 这种别名不能被信任为「仍然是条目自己的 risk」（#377 R371-03）。
 */
function findBinding(useNode, name) {
  for (let scope = useNode.parent; scope; scope = scope.parent) {
    // 内层函数作用域已经把 name 绑成参数 / 函数级 var（含块内 `var`）时，这里的 name 指的是
    // **内层绑定**，不能解析成外层同名别名——`((r) => riskText(r))(42)` 渲染的是 42，不是
    // 条目自己的 risk（#400 R400-L2）。唯一例外是立即调用且参数未被重新赋值、实参可解析
    // 的同名透传（#406 R403-R4）；实参解析不出来时仍退回「不是证据」。
    if (isFunctionScope(scope) && functionScopeDeclaresName(scope, name)) {
      const argument = parameterArgumentOf(scope, name);
      if (!argument) return null;
      return {
        decl: null,
        argument,
        reassigned: isReassignedInScope(scope.body ?? scope, name, null),
      };
    }
    const lists = statementListsOf(scope);
    if (!lists) continue;
    // 块内同名 `function r() {}` / `class r {}` 是**块级**绑定：块内对 r 的调用/使用指向它，
    // 不能继续向外解析成同名别名（旧实现只看变量声明 → fail open，#406 R403-R1）。
    // 函数声明在块内 hoist、class 在声明前是 TDZ，所以不按位置过滤。
    if (lists.some((statements) => statements.some((s) => statementBindsName(s, name)))) {
      return null;
    }
    let found = null;
    for (const statements of lists) {
      for (const statement of statements) {
        if (!ts.isVariableStatement(statement)) continue;
        for (const decl of statement.declarationList.declarations) {
          if (
            ts.isIdentifier(decl.name) &&
            decl.name.text === name &&
            decl.name.getStart() < useNode.getStart()
          ) {
            found = decl; // 同块内取最后一个：后声明的遮蔽前面的
          }
        }
      }
    }
    if (found) {
      return { decl: found, reassigned: isReassignedInScope(scope, found.name.text, found) };
    }
  }
  return null;
}

/** 函数作用域节点（含方法 / 访问器）：参数与函数级 var 会遮蔽外层同名绑定。 */
function isFunctionScope(node) {
  return (
    ts.isFunctionDeclaration(node) ||
    ts.isFunctionExpression(node) ||
    ts.isArrowFunction(node) ||
    ts.isMethodDeclaration(node) ||
    ts.isConstructorDeclaration(node) ||
    ts.isGetAccessorDeclaration(node) ||
    ts.isSetAccessorDeclaration(node)
  );
}

/** 会不会开新作用域（或声明同名新绑定）的节点（函数 / 块 / for 头部 / catch 参数）。 */
function isScopeBoundary(node) {
  return (
    isFunctionScope(node) ||
    ts.isClassDeclaration(node) ||
    ts.isBlock(node) ||
    ts.isForStatement(node) ||
    ts.isForOfStatement(node) ||
    ts.isForInStatement(node) ||
    ts.isCatchClause(node)
  );
}

/** 从绑定名（标识符 / 对象 / 数组解构，含默认值与 rest）递归收集绑定的名字。 */
function collectBindingNames(name, out) {
  if (!name) return out;
  if (ts.isIdentifier(name)) {
    out.add(name.text);
  } else if (ts.isObjectBindingPattern(name) || ts.isArrayBindingPattern(name)) {
    for (const element of name.elements) {
      if (ts.isBindingElement(element)) collectBindingNames(element.name, out);
    }
  }
  return out;
}

/** 绑定名是否声明了 target（解构声明也拆开看）。 */
function bindingDeclares(name, target) {
  return collectBindingNames(name, new Set()).has(target);
}

/**
 * 函数级（函数作用域）是否声明了 name：参数 + 函数体内 hoist 的 `var` / 函数声明。
 *
 * `var` 不产生块级绑定（F391-01），所以只能在**函数边界**上识别；块扫描不能把它当新绑定。
 * 嵌套函数是另一个函数作用域，扫描时提前返回。
 */
function functionScopeDeclaresName(fn, name) {
  for (const parameter of fn.parameters) {
    if (bindingDeclares(parameter.name, name)) return true;
  }
  if (!fn.body || !ts.isBlock(fn.body)) return false; // 简洁箭头函数体 / 无 body 的声明
  let found = false;
  const walk = (node) => {
    if (found) return;
    // 只有**函数体直接子节点**的函数声明才是本函数作用域的绑定（函数级 hoist）。
    // 块内 `function r() {}` 在模块（严格模式）里是**块级**绑定，不遮蔽外层同名变量；
    // 当成函数级绑定会整段跳过嵌套函数，漏掉其中对**外层别名**的真实二次赋值（#400 R400-M2）。
    if (ts.isFunctionDeclaration(node)) {
      if (node.parent === fn.body && node.name?.text === name) found = true;
      return;
    }
    if (isFunctionScope(node)) return; // 嵌套函数（含方法）是另一个函数作用域
    if (ts.isVariableDeclarationList(node)) {
      if ((node.flags & ts.NodeFlags.BlockScoped) === 0) {
        for (const decl of node.declarations) {
          if (bindingDeclares(decl.name, name)) {
            found = true;
            return;
          }
        }
      }
      return;
    }
    ts.forEachChild(node, walk);
  };
  walk(fn.body);
  return found;
}

/** 该作用域节点是否自己声明了同名绑定（会遮蔽外层同名变量）。 */
function declaresNameInScope(node, name) {
  if (isFunctionScope(node)) {
    return functionScopeDeclaresName(node, name);
  }
  // for / for-of / for-in 头部的 `let`/`const r` 是**新绑定**（块级作用域），循环体里的
  // `r = 1` 赋给的是它（#385 F385-02）；解构声明同样是新绑定（#394 F391-03）。
  // `var r` 不产生新绑定，仍算外层别名被赋值。
  if (ts.isForStatement(node) || ts.isForOfStatement(node) || ts.isForInStatement(node)) {
    const initializer = node.initializer;
    if (
      initializer &&
      ts.isVariableDeclarationList(initializer) &&
      (initializer.flags & ts.NodeFlags.BlockScoped) !== 0
    ) {
      return initializer.declarations.some((decl) => bindingDeclares(decl.name, name));
    }
    return false;
  }
  // `catch (r)` / `catch ({ r })` 参数也是新绑定，catch 块里的赋值不该算到外层别名头上
  // （#385 F385-02、#394 F391-03）。
  if (ts.isCatchClause(node) && node.variableDeclaration) {
    return bindingDeclares(node.variableDeclaration.name, name);
  }
  const lists = statementListsOf(node);
  if (!lists) return false;
  for (const statements of lists) {
    for (const statement of statements) {
      // 块内 `function r() {}` / `class r {}` 在严格模式下是**块级**绑定（#400 R400-M2、
      // #406 R403-R1）：块内对 r 的赋值属于它，不该算到外层别名头上。函数体直接子节点的
      // 函数声明仍属函数作用域，由 `functionScopeDeclaresName` 单独识别（这里不能把它当块级绑定）。
      if (statementBindsName(statement, name)) return true;
      if (!ts.isVariableStatement(statement)) continue;
      // 块内 `var` 是函数级绑定，**不是**新绑定（#394 F391-01）：块扫描只认 let/const。
      if ((statement.declarationList.flags & ts.NodeFlags.BlockScoped) === 0) continue;
      for (const decl of statement.declarationList.declarations) {
        if (bindingDeclares(decl.name, name)) return true;
      }
    }
  }
  return false;
}

/**
 * 解构左值（`{ r }` / `{ a: r }` / `[r]` / `[...r]`）是否把 name 绑成赋值目标（#385 F385-03）。
 * 只用于**赋值左值**；解构声明（`const { r } = item`）仍不解析。
 */
function destructuringTargets(name, pattern) {
  const node = unwrapExpression(pattern);
  if (!node) return false;
  if (ts.isIdentifier(node)) return node.text === name;
  if (ts.isObjectLiteralExpression(node)) {
    return node.properties.some((property) => {
      if (ts.isShorthandPropertyAssignment(property)) return property.name.text === name;
      if (ts.isPropertyAssignment(property)) {
        return destructuringTargets(name, property.initializer);
      }
      if (ts.isSpreadAssignment(property)) {
        return destructuringTargets(name, property.expression);
      }
      return false;
    });
  }
  if (ts.isArrayLiteralExpression(node)) {
    return node.elements.some((element) => destructuringTargets(name, element));
  }
  if (ts.isSpreadElement(node)) return destructuringTargets(name, node.expression);
  if (ts.isBinaryExpression(node) && node.operatorToken.kind === ts.SyntaxKind.EqualsToken) {
    // 解构默认值：`[r = 0] = xs` / `{ r = 0 } = x`
    return destructuringTargets(name, node.left);
  }
  return false;
}

/** 这个节点是不是「给 name 赋值」（`name = x` / `name += x` / `name++` / `for (name of …)` / 解构左值）。 */
function isAssignmentTo(node, name) {
  if (ts.isBinaryExpression(node)) {
    const kind = node.operatorToken.kind;
    const isAssignment =
      kind >= ts.SyntaxKind.FirstAssignment && kind <= ts.SyntaxKind.LastAssignment;
    if (!isAssignment) return false;
    const left = unwrapExpression(node.left);
    return Boolean(left) && destructuringTargets(name, left);
  }
  if (ts.isPrefixUnaryExpression(node) || ts.isPostfixUnaryExpression(node)) {
    if (
      node.operator !== ts.SyntaxKind.PlusPlusToken &&
      node.operator !== ts.SyntaxKind.MinusMinusToken
    ) {
      return false;
    }
    const operand = unwrapExpression(node.operand);
    return Boolean(operand) && ts.isIdentifier(operand) && operand.text === name;
  }
  if (ts.isForOfStatement(node) || ts.isForInStatement(node)) {
    const target = unwrapExpression(node.initializer);
    if (!target) return false;
    if (ts.isVariableDeclarationList(target)) {
      // `var` 头部不产生新绑定，仍是同一函数级变量的赋值；`let`/`const` 头部已在
      // `declaresNameInScope` 的遮蔽边界处提前跳过（#385 F385-02、#394 F391-02）。
      return (
        (target.flags & ts.NodeFlags.BlockScoped) === 0 &&
        target.declarations.some((decl) => bindingDeclares(decl.name, name))
      );
    }
    // `for ({ r } of …)` / `for ([r] of …)` 是**解构赋值**，不是声明（#394 F391-02）。
    return destructuringTargets(name, target);
  }
  return false;
}

/**
 * 无副作用字面量的**逐字文本**；不是登记的窄口字面量时返回 null（#416）。
 *
 * 只登记：数字 / 字符串 / 布尔 / `null` / 无插值模板。这些表达式的求值不读取任何绑定、
 * 不调用任何代码，也没有异常，因此「逐字文本相同 ⇒ 运行时值相同」。`0` 与 `0x0` /
 * `0` 与 `1` / `"true"` 与 `true` 的文本不同，仍按不同值处理（fail-closed）。
 * 正则 / BigInt / `-0` / 含插值模板不登记（拿不到「无副作用」的强保证，宁可判红）。
 */
function sideEffectFreeLiteralText(expression) {
  if (!expression) return null;
  const node = unwrapExpression(expression);
  if (!node) return null;
  switch (node.kind) {
    case ts.SyntaxKind.NumericLiteral:
    case ts.SyntaxKind.StringLiteral:
    case ts.SyntaxKind.NoSubstitutionTemplateLiteral:
    case ts.SyntaxKind.TrueKeyword:
    case ts.SyntaxKind.FalseKeyword:
    case ts.SyntaxKind.NullKeyword:
      // 逐字文本（不是规范化后的值）：`0` / `0x0`、`"x"` / `'x'` 都算不同文本。
      return node.getText();
    default:
      return null;
  }
}

/**
 * 同一函数作用域里的 `var` **再声明并带初始化式**（`var r = 0`）就是给同一个绑定重新赋值
 * （#400 R400-L1）：`var` 不产生块级新绑定，`{ var r = 0; }` 会覆盖外层别名，之后
 * `riskText(r)` 渲染的是 0 而不是条目自己的 risk。
 *
 * 绑定自身的声明必须排除（`bindingDecl`），否则每个 `var` 别名都会被误判成二次赋值；
 * `var r;`（无初始化式）不写值，仍由后续的 `r = …` 赋值分支命中。
 *
 * #416 的可证安全窄口：别名声明与同名再声明的初始化式**都是无副作用字面量**且
 * **逐字文本相同**时，这次再声明写回的值与别名完全相同 ⇒ 不算「覆盖别名」。
 * 为什么这里放宽不会 fail-open（逐条对应历史评审 F-1 的反例）：
 *   1. 两次初始化式都是字面量 ⇒ 求值不读 `item`、不调用函数，「文本相同」即可推出
 *      「值相同」；F-1 的 `item` 被改写 / 被块级绑定遮蔽 / 被重新赋值三类反例都要求
 *      初始化式是**表达式**（`item.risk` / `f()`），不满足「字面量」前提，仍判红；
 *   2. 放宽只影响「这次再声明算不算覆盖」，**不会让徽标证据变绿**：字面量初始化的别名
 *      `r` 在 `pathOf()` 里解析不到条目路径（`pathOf(0)` 为 null，实参退回标识符 `r`），
 *      所以 `riskText(r)` 仍会以「实参没解析回条目自己的 risk」判红——守卫不会把
 *      「徽标渲染常量」当成合法（这是本文件存在的意义，不能被这条放宽绕过）；
 *   3. 非字面量即使文本相同（`var r = item.risk; var r = item.risk;`、`var r = f(); var r = f();`、
 *      含插值模板）**不放宽**，仍按 #406 评审 F-1 的结论判红（已知误红边界）。
 */
function isVarRedeclaration(node, name, bindingDecl) {
  if (node === bindingDecl) return false;
  if (!ts.isVariableDeclaration(node)) return false;
  const list = node.parent;
  if (!ts.isVariableDeclarationList(list)) return false;
  if ((list.flags & ts.NodeFlags.BlockScoped) !== 0) return false; // let/const 是块级新绑定
  if (!node.initializer) return false;
  // #416 可证安全窄口：两侧都是无副作用字面量且逐字文本相同 ⇒ 写回同值，不算覆盖别名。
  // 其余（调用 / 成员访问 / 含插值模板 / 文本不同 / 无初始化式 / let / const）一律维持判红。
  // 「为什么不会 fail-open」的完整论证见本函数上方注释。
  if (bindingDecl && ts.isIdentifier(node.name)) {
    const literal = sideEffectFreeLiteralText(node.initializer);
    const aliasLiteral = sideEffectFreeLiteralText(bindingDecl.initializer);
    if (literal !== null && aliasLiteral !== null && literal === aliasLiteral) return false;
  }
  return bindingDeclares(node.name, name);
}

/**
 * 作用域内该标识符是否**被再次赋值**（#377 R371-03）。
 * 嵌套的**同名遮蔽**作用域（里面自己声明了同名变量）不算——那是另一个变量。
 * `bindingDecl` 是别名自身的声明，`var` 再声明判定时要排除它（#400 R400-L1）。
 */
function isReassignedInScope(scope, name, bindingDecl) {
  let found = false;
  const walk = (node) => {
    if (found) return;
    if (node !== scope && isScopeBoundary(node) && declaresNameInScope(node, name)) return;
    if (isAssignmentTo(node, name) || isVarRedeclaration(node, name, bindingDecl)) {
      found = true;
      return;
    }
    ts.forEachChild(node, walk);
  };
  walk(scope);
  return found;
}

/** 实参是否是「在作用域内被再次赋值」的本地别名（#377 R371-03）。 */
function reassignedAliasOf(expression) {
  const node = unwrapExpression(expression);
  if (!node || !ts.isIdentifier(node)) return null;
  const binding = findBinding(node, node.text);
  if (!binding || !binding.reassigned) return null;
  return node.text;
}

/** 属性访问的**基名**：只认裸标识符（`item` / `cur`），不追它的初始化式。 */
function baseNameOf(expression) {
  const node = unwrapExpression(expression);
  return node && ts.isIdentifier(node) ? node.text : null;
}

/**
 * 把表达式解析成属性路径（`item.risk` / `cur.risk`）。
 *
 * 别名只在这一层（整参数是标识符时）解析：`const r = item.risk; riskText(r)` → `item.risk`。
 * 属性访问的基名不追初始化式——`const cur = items[idx] ?? null; riskText(cur.risk)` 里的
 * `cur` 是派生值，本身就是要断言的「条目」，展开它反而会把真实写法判成解析失败。
 * 别名解析不出来时退回标识符文本，方向是「保留名字、宁可报错」。
 *
 * @param {ts.Expression | undefined} expression
 * @param {Set<ts.Node>} seen 别名链防环
 * @returns {string | null}
 */
function pathOf(expression, seen) {
  const node = unwrapExpression(expression);
  if (!node) return null;
  if (ts.isIdentifier(node)) {
    const binding = findBinding(node, node.text);
    // 别名 / 立即调用参数解析不出来时退回标识符文本，方向是「保留名字、宁可报错」。
    // 别名被再次赋值 → 不再信任它等于条目自己的 risk（#377 R371-03）。
    const valueNode = binding ? (binding.decl ? binding.decl.initializer : binding.argument) : null;
    const seenKey = binding ? (binding.decl ?? binding.argument) : null;
    if (binding && !binding.reassigned && valueNode && seenKey && !seen.has(seenKey)) {
      seen.add(seenKey);
      try {
        const resolved = pathOf(valueNode, seen);
        if (resolved) return resolved;
      } finally {
        seen.delete(seenKey);
      }
    }
    return node.text;
  }
  if (ts.isPropertyAccessExpression(node)) {
    const base = baseNameOf(node.expression);
    return base ? `${base}.${node.name.text}` : null;
  }
  if (ts.isElementAccessExpression(node)) {
    const key = unwrapExpression(node.argumentExpression);
    if (!key || !ts.isStringLiteralLike(key)) return null;
    const base = baseNameOf(node.expression);
    return base ? `${base}.${key.text}` : null;
  }
  if (
    ts.isBinaryExpression(node) &&
    node.operatorToken.kind === ts.SyntaxKind.QuestionQuestionToken &&
    ts.isNumericLiteral(node.right)
  ) {
    // `item?.risk ?? 0`：徽标外层已有 `item.risk !== undefined` 守卫，右值不改变渲染（等价写法）
    return pathOf(node.left, seen);
  }
  return null;
}

/** 调用是否形如 `name(...)`（裸标识符被调）。 */
const isNamedCall = (node, name) =>
  ts.isCallExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === name;

const isRiskTextCall = (node) => isNamedCall(node, "riskText");

const isMathRoundCall = (node) =>
  ts.isCallExpression(node) &&
  ts.isPropertyAccessExpression(node.expression) &&
  node.expression.name.text === "round" &&
  ts.isIdentifier(node.expression.expression) &&
  node.expression.expression.text === "Math";

/** 收集子树里满足 predicate 的节点（含 root 自身）。 */
function collectNodes(root, predicate) {
  const hits = [];
  const walk = (node) => {
    if (predicate(node)) hits.push(node);
    ts.forEachChild(node, walk);
  };
  walk(root);
  return hits;
}

/**
 * 从表达式求**静态**字符串值：字符串字面量 / 无插值模板 / 全字面量拼接（`"a" + "b"`）。
 * 含动态部分（变量、条件表达式、有插值的模板…）时返回 null。
 */
function staticStringOf(expression) {
  const node = unwrapExpression(expression);
  if (!node) return null;
  if (ts.isStringLiteralLike(node)) return node.text;
  if (ts.isBinaryExpression(node) && node.operatorToken.kind === ts.SyntaxKind.PlusToken) {
    const left = staticStringOf(node.left);
    const right = staticStringOf(node.right);
    return left === null || right === null ? null : left + right;
  }
  return null;
}

/**
 * JSX 开标签上指定属性的**静态**字符串值：字符串字面量 / `{"..."}` / 全字面量拼接 /
 * 无插值模板（#385 F385-05）；含动态部分的表达式返回 null（fail-closed）。
 */
function jsxStringAttribute(opening, name) {
  for (const attribute of opening.attributes.properties) {
    if (
      ts.isJsxAttribute(attribute) &&
      attribute.name.getText() === name &&
      attribute.initializer
    ) {
      const initializer = attribute.initializer;
      if (ts.isStringLiteral(initializer)) return initializer.text;
      if (ts.isJsxExpression(initializer) && initializer.expression) {
        return staticStringOf(initializer.expression);
      }
    }
  }
  return null;
}

/** 子树里是否渲染了 `t("风险")`。 */
function containsRiskLabel(root) {
  return (
    collectNodes(root, (node) => {
      if (!isNamedCall(node, "t")) return false;
      const [first] = node.arguments;
      return Boolean(first && ts.isStringLiteralLike(first) && first.text === RISK_LABEL_TEXT);
    }).length > 0
  );
}

/** className 的**静态类名切片**（按空白切分；字符串字面量 / 静态表达式；动态表达式为空）。 */
function classTokensOf(element) {
  const className = jsxStringAttribute(element.openingElement, "className");
  return className === null ? [] : className.split(/\s+/).filter(Boolean);
}

/**
 * 复核页风险徽标：className 的类名切片里**精确**含 `rv-risk`。
 * （`rv-risk-note` 这类前缀同名**不算**徽标——改名必须响亮变红，不能静默放过。）
 */
function isReviewRiskBadge(element) {
  return classTokensOf(element).includes("rv-risk");
}

/** 队列条风险徽标：类名切片里精确含 `conf-badge`，且子树渲染了 `t("风险")`。 */
function isQueueRiskBadge(element) {
  return classTokensOf(element).includes("conf-badge") && containsRiskLabel(element);
}

/** 子树里是否存在解析回 expected 路径的属性访问。 */
function containsPath(root, expected) {
  return (
    collectNodes(root, (node) => {
      if (!ts.isPropertyAccessExpression(node) && !ts.isElementAccessExpression(node)) {
        return false;
      }
      return pathOf(node, new Set()) === expected;
    }).length > 0
  );
}

/** 文件内不得本地重定义 riskText：遮蔽导入会让徽标里的调用变成假证据（同 R1 的 fail open）。 */
function riskTextShadowProblems(file, sf) {
  const shadows = collectNodes(sf, (node) => {
    if (
      ts.isFunctionDeclaration(node) ||
      ts.isFunctionExpression(node) ||
      ts.isClassDeclaration(node)
    ) {
      return node.name?.text === "riskText";
    }
    if (ts.isVariableDeclaration(node) || ts.isParameter(node)) {
      // 解构声明（`const { riskText } = helpers;` / `const [riskText] = …`）同样把
      // `riskText` 绑成文件内局部变量；catch 的绑定也是 VariableDeclaration（含解构参数）。
      // 只认标识符会让这些形态静默遮蔽导入 → 徽标里的调用成为假证据（#400 R400-M1）。
      return bindingDeclares(node.name, "riskText");
    }
    return false;
  });
  return shadows.map(
    (node) =>
      `${file}:${lineOf(sf, node)} 文件内不得重定义 riskText（会遮蔽导入，使徽标里的调用成为假证据）`,
  );
}

/**
 * 结构守卫主体：返回违规说明（空数组 = 通过）。
 * @param {string} file 用于报错定位的文件名
 * @param {string} src 源码
 * @param {{ property: string, badgeHint: string, where: string, isBadge: (element: ts.JsxElement) => boolean }} spec
 * @returns {string[]}
 */
function riskRenderProblems(file, src, spec) {
  const sf = parseSource(file, src);
  const problems = riskTextShadowProblems(file, sf);
  const badges = collectNodes(sf, (node) => ts.isJsxElement(node) && spec.isBadge(node));
  if (badges.length === 0) {
    problems.push(
      `${file}: 找不到${spec.where}风险徽标（${spec.badgeHint}）；` +
        "若是有意重命名渲染标记，请同步更新本守卫。" +
        "className 只接受字符串字面量 / 无插值模板 / 全字面量拼接（含动态部分的表达式无法静态识别）",
    );
    return problems;
  }

  for (const badge of badges) {
    const calls = collectNodes(badge, isRiskTextCall);
    let evidence = 0;
    let correctArgCalls = 0;
    for (const call of calls) {
      if (call.arguments.length !== 1) {
        problems.push(
          `${file}:${lineOf(sf, call)} riskText(...) 必须只接收一个实参（徽标只渲染一个风险值），` +
            `实际 ${call.arguments.length} 个`,
        );
        continue;
      }
      const path = pathOf(call.arguments[0], new Set());
      if (path !== spec.property) {
        const alias = reassignedAliasOf(call.arguments[0]);
        problems.push(
          alias
            ? `${file}:${lineOf(sf, call)} 风险徽标里的 riskText(...) 实参 ${alias} 是本地别名，` +
                `但它在作用域内被再次赋值，不能确认它仍是条目自己的 ${spec.property}`
            : `${file}:${lineOf(sf, call)} 风险徽标里的 riskText(...) 实参必须解析回条目自己的 ` +
                `${spec.property}，实际解析为 ${path ?? JSON.stringify(call.arguments[0].getText(sf))}`,
        );
        continue;
      }
      correctArgCalls += 1;
      // 只有**徽标的 JSX 渲染位置**上的调用才算证据（#377 R371-02）
      if (renderPositionOf(call, badge)) evidence += 1;
    }
    for (const call of collectNodes(badge, isMathRoundCall)) {
      if (call.arguments.some((argument) => containsPath(argument, spec.property))) {
        problems.push(
          `${file}:${lineOf(sf, call)} 风险徽标不得内联 Math.round(${spec.property}…) 绕开 riskText()`,
        );
      }
    }
    // 每个徽标**各自**都要有证据（#377 R371-06）：第二个徽标渲常量同样会红
    if (evidence === 0) {
      const detail =
        calls.length === 0
          ? "；当前徽标里一个 riskText(...) 调用都没有"
          : correctArgCalls > 0
            ? "；riskText(...) 调用不在 JSX 渲染位置" +
              "（属性值 / 二元表达式 / 逗号表达式 / void 内都不算证据）"
            : "";
      problems.push(
        `${file}: ${spec.where}风险徽标必须用条目自己的 ${spec.property} 调 riskText(...) 渲染` +
          `（改成常量 / 别的值即视为回归${detail}）`,
      );
    }
  }
  return problems;
}

/** 具名导入守卫：必须从路径以 `riskText` 结尾的模块导入 riskText（AST 判定，注释不算）。 */
function importProblemsOf(file, src) {
  const sf = parseSource(file, src);
  for (const statement of sf.statements) {
    if (!ts.isImportDeclaration(statement)) continue;
    const specifier = statement.moduleSpecifier;
    if (!ts.isStringLiteral(specifier) || !/(^|\/)riskText$/.test(specifier.text)) continue;
    const bindings = statement.importClause?.namedBindings;
    if (!bindings || !ts.isNamedImports(bindings)) continue;
    for (const element of bindings.elements) {
      // 与调用守卫口径一致：**不接受**别名导入（`import { riskText as rt }`）
      if (element.propertyName === undefined && element.name.text === "riskText") return [];
    }
  }
  return [
    `${file}: 必须从 riskText 模块（模块路径以 riskText 结尾）具名导入 riskText` +
      "（不接受 `import { riskText as rt }` 别名：调用守卫同样不认别名）",
  ];
}

const reviewSrc = readFileSync(
  new URL("../src/features/review/ReviewPage.tsx", import.meta.url),
  "utf8",
);
const queueSrc = readFileSync(
  new URL("../src/features/library/QueueBar.tsx", import.meta.url),
  "utf8",
);

/** 两个结构守卫目标（真实文件）。 */
const RISK_RENDER_CASES = [
  {
    where: "复核页",
    file: "ReviewPage.tsx",
    src: reviewSrc,
    property: "item.risk",
    badgeHint: 'className 含 "rv-risk" 的 JSX 元素',
    isBadge: isReviewRiskBadge,
  },
  {
    where: "队列条",
    file: "QueueBar.tsx",
    src: queueSrc,
    property: "cur.risk",
    badgeHint: 'className 含 "conf-badge" 且渲染 t("风险") 的 JSX 元素',
    isBadge: isQueueRiskBadge,
  },
];

test("两个组件的风险徽标把各自条目的 risk 交给 riskText（AST 判定；不覆盖注释与死代码）", () => {
  for (const spec of RISK_RENDER_CASES) {
    assert.deepEqual(
      riskRenderProblems(spec.file, spec.src, spec),
      [],
      `${spec.where}风险徽标必须用 ${spec.property} 调 riskText(...)（边界见本文件「结构守卫」注释）`,
    );
  }
});

test("两个组件都从 riskText 模块具名导入 riskText", () => {
  for (const { file, src } of RISK_RENDER_CASES) {
    assert.deepEqual(importProblemsOf(file, src), [], `${file} 的导入守卫必须通过`);
  }
});

// ---------- 守卫自检：判定器必须真的会命中，也不能误伤等价写法 ----------
//
// 下面的合成 TSX 探针钉的是**能力边界**，不是「多测几个正常输入」：
//   - 正向：渲染常量 + 原调用留在注释（#360 R1）、常量实参、别的字段、String()、内联 Math.round；
//   - 负向：多一层括号、换行 / 格式化、本地别名（含链式）、字符串下标、注释里的 Math.round
//     （#360 R2）。
// 把判定器改回裸正则 / 窗口，或改成恒不命中、恒命中，都会在这些探针上变红。

const REVIEW_PROBE = ({
  prelude = "",
  expression,
  attribute = "",
  className = "rv-risk num",
  classNameJsx = "",
  secondBadge = "",
}) =>
  [
    'import { riskText } from "./riskText";',
    "function Row({ item, t }: Props) {",
    prelude ? `  ${prelude}` : null,
    "  return (",
    "    <div>",
    "      {item.risk !== undefined && (",
    `        <span ${classNameJsx || `className="${className}"`}${attribute}>`,
    `          {" · "}{t("风险")} ${expression}`,
    "        </span>",
    "      )}",
    secondBadge ? `        ${secondBadge}` : null,
    "    </div>",
    "  );",
    "}",
    "",
  ]
    .filter((line) => line !== null)
    .join("\n");

const QUEUE_PROBE = ({
  prelude = "",
  expression,
  attribute = "",
  className = "conf-badge",
  classNameJsx = "",
  secondBadge = "",
}) =>
  [
    'import { riskText } from "../review/riskText";',
    "function Bar({ cur, t }: Props) {",
    prelude ? `  ${prelude}` : null,
    "  return (",
    '    <div className="queue-head">',
    "      {cur.risk !== undefined && (",
    `        <span ${classNameJsx || `className="${className}"`}${attribute}>{t("风险")} ` +
      expression +
      "</span>",
    "      )}",
    secondBadge ? `        ${secondBadge}` : null,
    "    </div>",
    "  );",
    "}",
    "",
  ]
    .filter((line) => line !== null)
    .join("\n");

const reviewProbeSpec = { ...RISK_RENDER_CASES[0], file: "ReviewProbe.tsx" };
const queueProbeSpec = { ...RISK_RENDER_CASES[1], file: "QueueProbe.tsx" };

/** 断言守卫拒绝了这份源码，并返回问题清单（供进一步断言具体措辞）。 */
function expectRejected(spec, src, hint) {
  const problems = riskRenderProblems(spec.file, src, spec);
  assert.ok(
    problems.length > 0,
    `${hint}：结构守卫必须变红（漏检 = fail open）；实际输出：${JSON.stringify(problems)}`,
  );
  return problems;
}

/** 断言守卫接受了这份源码。 */
function expectAccepted(spec, src, hint) {
  assert.deepEqual(
    riskRenderProblems(spec.file, src, spec),
    [],
    `${hint}：等价写法不得误红（解析规则见本文件「结构守卫」注释）`,
  );
}

test("守卫自检：#360 R1 渲染常量、原调用留在注释里必须变红（复核页 / 队列条）", () => {
  const mutants = [
    [reviewProbeSpec, REVIEW_PROBE({ expression: "{/* riskText(item.risk) */}42" }), "复核页"],
    [queueProbeSpec, QUEUE_PROBE({ expression: "{/* riskText(cur.risk) */}42" }), "队列条"],
  ];
  for (const [spec, src, label] of mutants) {
    const problems = expectRejected(spec, src, `${label}：常量 42 + 注释里的原调用`);
    assert.ok(
      problems.some((problem) => problem.includes(`条目自己的 ${spec.property}`)),
      `${label}：失败信息必须指向「riskText 实参没有解析回 ${spec.property}」，实际：\n${problems.join("\n")}`,
    );
  }
});

test("守卫自检：常量实参 / 别的字段 / String() / 内联 Math.round 都必须变红", () => {
  const rejected = [
    [reviewProbeSpec, REVIEW_PROBE({ expression: "{riskText(42)}" }), "复核页 riskText(42)"],
    [
      reviewProbeSpec,
      REVIEW_PROBE({ expression: "{riskText(other.risk)}" }),
      "复核页 riskText(other.risk)",
    ],
    [
      reviewProbeSpec,
      REVIEW_PROBE({ expression: "{String(item.risk)}" }),
      "复核页 String(item.risk)",
    ],
    [
      reviewProbeSpec,
      REVIEW_PROBE({ expression: "{Math.round(item.risk * 100)}" }),
      "复核页内联 Math.round",
    ],
    [
      queueProbeSpec,
      QUEUE_PROBE({ expression: "{riskText(cur.score)}" }),
      "队列条 riskText(cur.score)",
    ],
    [
      queueProbeSpec,
      QUEUE_PROBE({ expression: "{Math.round(cur.risk * 100)}" }),
      "队列条内联 Math.round",
    ],
  ];
  for (const [spec, src, label] of rejected) {
    expectRejected(spec, src, label);
  }

  // 同一类 fail open：徽标里写着 riskText(item.risk)，但文件内用同名本地函数遮蔽了导入。
  const shadowed = REVIEW_PROBE({ expression: "{riskText(item.risk)}" }).replace(
    'import { riskText } from "./riskText";',
    'import { riskText } from "./riskText";\nfunction riskText(): string { return "42"; }',
  );
  const shadowProblems = expectRejected(reviewProbeSpec, shadowed, "复核页本地重定义 riskText");
  assert.ok(
    shadowProblems.some((problem) => problem.includes("遮蔽导入")),
    `本地重定义 riskText 必须被单独指认，实际：\n${shadowProblems.join("\n")}`,
  );
});

test("守卫自检：#360 R2 多括号 / 换行 / 本地别名 / 字符串下标 / 注释里的 Math.round 不得误红", () => {
  const accepted = [
    [reviewProbeSpec, REVIEW_PROBE({ expression: "{riskText(item.risk)}" }), "复核页直调"],
    [
      reviewProbeSpec,
      REVIEW_PROBE({ expression: "{riskText((item.risk))}" }),
      "复核页多一层括号",
    ],
    [
      reviewProbeSpec,
      REVIEW_PROBE({ expression: "{riskText((((item.risk))))}" }),
      "复核页多层括号",
    ],
    [
      reviewProbeSpec,
      REVIEW_PROBE({
        expression: "{\n            riskText(\n              (item.risk),\n            )\n          }",
      }),
      "复核页多行格式化",
    ],
    [
      reviewProbeSpec,
      REVIEW_PROBE({ prelude: "const r = item.risk;", expression: "{riskText(r)}" }),
      "复核页本地别名",
    ],
    [
      reviewProbeSpec,
      REVIEW_PROBE({
        prelude: "const a = item.risk; const b = (a);",
        expression: "{riskText(b)}",
      }),
      "复核页链式别名",
    ],
    [
      reviewProbeSpec,
      REVIEW_PROBE({ expression: '{riskText(item["risk"])}' }),
      "复核页字符串下标",
    ],
    [
      reviewProbeSpec,
      REVIEW_PROBE({ expression: "{/* Math.round(item.risk * 100) */}{riskText(item.risk)}" }),
      "复核页注释里的 Math.round",
    ],
    [
      queueProbeSpec,
      QUEUE_PROBE({ expression: "{riskText((cur.risk))}" }),
      "队列条多一层括号",
    ],
    [
      queueProbeSpec,
      QUEUE_PROBE({ prelude: "const r = cur.risk;", expression: "{riskText(r)}" }),
      "队列条本地别名",
    ],
  ];
  for (const [spec, src, label] of accepted) {
    expectAccepted(spec, src, label);
  }
});

// ---------- 端到端：在**真实文件**上注入变异（#360 的验收形态） ----------
//
// 变异按 **AST 区间**注入，不按源码字面量锚点：真实文件将来把调用改成 `riskText((item.risk))`
// 或换行重排，本段仍能定位到同一个调用，不会因为「锚点字面量不存在」而误红（R2 的同一问题）。

/** 在真实源码里定位徽标内的 riskText(...) 调用。 */
function locateRiskCall(src, spec) {
  const sf = parseSource(spec.file, src);
  for (const badge of collectNodes(sf, (node) => ts.isJsxElement(node) && spec.isBadge(node))) {
    const [call] = collectNodes(badge, isRiskTextCall);
    if (call) return { sf, call };
  }
  return { sf, call: null };
}

/**
 * 按 AST 区间替换：`{ call }` 替换整个 riskText(...) 调用，`{ argument }` 只替换实参。
 * @returns {string} 变异后的源码
 */
function mutateRiskCall(src, spec, { call, argument }) {
  const located = locateRiskCall(src, spec);
  assert.ok(
    located.call,
    `${spec.file}: 必须能在${spec.where}风险徽标里定位到 riskText(...) 调用；` +
      "源码结构变了（渲染标记或调用形式），请同步更新本守卫",
  );
  const node = located.call;
  assert.ok(node.arguments.length > 0, `${spec.file}: riskText(...) 必须带实参`);
  const target = argument === undefined ? node : node.arguments[0];
  const replacement = argument === undefined ? call : argument;
  return (
    src.slice(0, target.getStart(located.sf)) + replacement + src.slice(target.getEnd())
  );
}

test("端到端 #360 R1：真实文件注入「常量 + 原调用留注释」必须变红", () => {
  const mutants = [
    [RISK_RENDER_CASES[0], "复核页"],
    [RISK_RENDER_CASES[1], "队列条"],
  ];
  for (const [spec, label] of mutants) {
    const mutant = mutateRiskCall(spec.src, spec, {
      // 徽标里只剩常量 42，原调用退化成注释 trivia——旧的正则 + 窗口写法会把它当成证据。
      call: `42 /* riskText(${spec.property}) */`,
    });
    const problems = expectRejected(spec, mutant, `${label}：真实文件里的常量 + 注释`);
    assert.ok(
      problems.some((problem) => problem.includes(`条目自己的 ${spec.property}`)),
      `${label}：失败信息必须指出徽标里的 riskText 实参未解析回 ${spec.property}，实际：\n${problems.join("\n")}`,
    );
  }
});

test("端到端 #360 R2：真实文件里的括号 / 换行 / 本地别名不得误红", () => {
  const mutants = [
    [
      RISK_RENDER_CASES[0],
      { argument: "(item.risk)" },
      "复核页多一层括号",
    ],
    [
      RISK_RENDER_CASES[0],
      { argument: "(\n                    item.risk\n                  )" },
      "复核页换行格式化",
    ],
    [
      RISK_RENDER_CASES[0],
      { call: "(() => {\n                  const r = item.risk;\n                  return riskText(r);\n                })()" },
      "复核页本地别名",
    ],
    [RISK_RENDER_CASES[1], { argument: "(cur.risk)" }, "队列条多一层括号"],
    [
      RISK_RENDER_CASES[1],
      { call: "(() => {\n            const r = cur.risk;\n            return riskText(r);\n          })()" },
      "队列条本地别名",
    ],
  ];
  for (const [spec, mutation, label] of mutants) {
    expectAccepted(spec, mutateRiskCall(spec.src, spec, mutation), label);
  }
});

test("端到端：真退化 String(item.risk) / String(cur.risk) 仍必须变红", () => {
  for (const [spec, label] of [
    [RISK_RENDER_CASES[0], "复核页"],
    [RISK_RENDER_CASES[1], "队列条"],
  ]) {
    const mutant = mutateRiskCall(spec.src, spec, { call: `String(${spec.property})` });
    const problems = expectRejected(spec, mutant, `${label}：String(...) 退化`);
    assert.ok(
      problems.some((problem) => problem.includes(`条目自己的 ${spec.property}`)),
      `${label}：真退化必须被指认为「没有用 riskText 渲染 ${spec.property}」，实际：\n${problems.join("\n")}`,
    );
  }
});

// ---------- #377：渲染位置（R371-02）与别名二次赋值（R371-03） ----------
//
// #371 评审（artifacts/iterations/review-371.md）构造的「调用了但徽标渲染常量」形态
// 全部能骗过旧守卫：`{(riskText(item.risk), 42)}`（逗号）、`{riskText(item.risk) && 42}`（&&）、
// `{void riskText(item.risk)}42`（void）、`data-risk={riskText(item.risk)}`（只在属性里）、
// 以及 QueueBar 的逗号形态——旧守卫只看到「徽标子树里**出现过** riskText(...)」就放行，
// 而徽标可见文本其实是常量 42。下面的用例逐条钉住这些形态（红）与等价写法（不红）。

/** 定位徽标里 riskText 调用所在的 `{…}` 容器（整个 JSX 表达式）。 */
function locateRiskExpression(src, spec) {
  const { sf, call } = locateRiskCall(src, spec);
  assert.ok(
    call,
    `${spec.file}: 必须能在${spec.where}风险徽标里定位到 riskText(...) 调用；` +
      "源码结构变了（渲染标记或调用形式），请同步更新本守卫",
  );
  let node = call;
  while (node.parent && !ts.isJsxExpression(node.parent)) node = node.parent;
  assert.ok(node.parent, `${spec.file}: riskText(...) 调用必须挂在某个 JSX 表达式里`);
  return { sf, expression: node.parent };
}

/** 用给定片段替换徽标里 riskText 调用所在的整个 `{…}` 容器。 */
function mutateRiskExpression(src, spec, replacement) {
  const { sf, expression } = locateRiskExpression(src, spec);
  return (
    src.slice(0, expression.getStart(sf)) + replacement + src.slice(expression.getEnd())
  );
}

/**
 * 把调用挪进 `data-risk` 属性、并把徽标的可见内容换成常量 42：
 * 调用仍被求值，但**没有**渲染出来（#377 R371-02 的属性内形态）。
 */
function mutateBadgeAttribute(src, spec) {
  const { sf, expression } = locateRiskExpression(src, spec);
  const badge = collectNodes(sf, (node) => ts.isJsxElement(node) && spec.isBadge(node))[0];
  assert.ok(badge, `${spec.file}: 必须能找到${spec.where}风险徽标`);
  const className = badge.openingElement.attributes.properties.find(
    (property) =>
      ts.isJsxAttribute(property) && property.name.getText() === "className",
  );
  assert.ok(className, `${spec.file}: 徽标必须有 className 属性`);
  const edits = [
    // 可见内容换成常量 42
    { start: expression.getStart(sf), end: expression.getEnd(), text: "42" },
    // 调用挪进属性
    {
      start: className.getEnd(),
      end: className.getEnd(),
      text: ` data-risk={riskText(${spec.property})}`,
    },
  ].sort((a, b) => b.start - a.start);
  let out = src;
  for (const edit of edits) {
    out = out.slice(0, edit.start) + edit.text + out.slice(edit.end);
  }
  return out;
}

/**
 * #377 的两个守卫目标（复核页 / 队列条）：真实文件 + 对应探针 + 条目风险路径。
 */
const R371_TARGETS = [
  {
    where: "复核页",
    spec: RISK_RENDER_CASES[0],
    probeSpec: reviewProbeSpec,
    probe: REVIEW_PROBE,
    property: "item.risk",
  },
  {
    where: "队列条",
    spec: RISK_RENDER_CASES[1],
    probeSpec: queueProbeSpec,
    probe: QUEUE_PROBE,
    property: "cur.risk",
  },
];

/**
 * #377 R371-02：4 种「调用了但徽标渲染常量」的形态。
 * 前三种改徽标的**渲染表达式**；`attribute` 那种把调用挪进属性、可见内容只剩常量 42。
 */
const R371_02_FORMS = [
  { label: "逗号表达式", expression: (property) => `{(riskText(${property}), 42)}` },
  { label: "&& 表达式", expression: (property) => `{riskText(${property}) && 42}` },
  { label: "void 表达式", expression: (property) => `{void riskText(${property})}42` },
  { label: "属性内调用", attribute: true },
];

test("守卫自检：#377 R371-02 「调用了但徽标渲染常量」必须变红（逗号 / && / void / 属性内）", () => {
  for (const target of R371_TARGETS) {
    for (const form of R371_02_FORMS) {
      const label = `${target.where}${form.label}`;
      const src = form.attribute
        ? target.probe({
            expression: "42",
            attribute: ` data-risk={riskText(${target.property})}`,
          })
        : target.probe({ expression: form.expression(target.property) });
      const problems = expectRejected(target.probeSpec, src, label);
      assert.ok(
        problems.some((problem) => problem.includes(`条目自己的 ${target.property}`)),
        `${label}：失败信息必须指向「徽标必须用 ${target.property} 渲染」，实际：\n${problems.join("\n")}`,
      );
    }
  }

  // 刁钻角落：调用被塞进**属性里的元素**（属性值不可见 → 徽标可见文本仍是 42）
  expectRejected(
    reviewProbeSpec,
    REVIEW_PROBE({ expression: "42", attribute: " title={<b>{riskText(item.risk)}</b>}" }),
    "复核页属性内嵌元素",
  );
});

test("守卫自检：#377 R371-03 别名在作用域内被再次赋值必须变红", () => {
  for (const target of R371_TARGETS) {
    const sources = [
      [
        "别名二次赋值",
        target.probe({
          prelude: `let r: number = ${target.property}; r = 0;`,
          expression: "{riskText(r)}",
        }),
      ],
      [
        "IIFE 别名二次赋值",
        target.probe({
          expression: `{(() => { let r: number = ${target.property}; r = 0; return riskText(r); })()}`,
        }),
      ],
    ];
    for (const [form, src] of sources) {
      const label = `${target.where}${form}`;
      const problems = expectRejected(target.probeSpec, src, label);
      assert.ok(
        problems.some((problem) => problem.includes("再次赋值")),
        `${label}：失败信息必须指出「别名被再次赋值」，实际：\n${problems.join("\n")}`,
      );
    }
  }
});

test("守卫自检：#377 未被再次赋值的 let 别名仍不得误红（边界：只有二次赋值才判红）", () => {
  for (const target of R371_TARGETS) {
    const sources = [
      [
        "未重赋值的 let 别名",
        target.probe({
          prelude: `let r = ${target.property};`,
          expression: "{riskText(r)}",
        }),
      ],
      [
        "未重赋值别名的 IIFE 包装",
        target.probe({
          prelude: `let r = ${target.property};`,
          expression: "{(() => { const inner = r; return riskText(inner); })()}",
        }),
      ],
    ];
    for (const [form, src] of sources) {
      expectAccepted(target.probeSpec, src, `${target.where}${form}`);
    }
  }
});

test("端到端 #377 R371-02：真实文件里「调用了但徽标渲染常量」必须变红", () => {
  for (const target of R371_TARGETS) {
    for (const form of R371_02_FORMS) {
      const label = `${target.where}${form.label}`;
      const mutant = form.attribute
        ? mutateBadgeAttribute(target.spec.src, target.spec)
        : mutateRiskExpression(
            target.spec.src,
            target.spec,
            form.expression(target.spec.property),
          );
      const problems = expectRejected(target.spec, mutant, label);
      assert.ok(
        problems.some((problem) => problem.includes(`条目自己的 ${target.spec.property}`)),
        `${label}：失败信息必须指向「徽标必须用 ${target.spec.property} 渲染」，实际：\n${problems.join("\n")}`,
      );
    }
  }
});

test("端到端 #377 R371-03：真实文件里别名被再次赋值必须变红", () => {
  for (const target of R371_TARGETS) {
    const mutant = mutateRiskCall(target.spec.src, target.spec, {
      call: `(() => { let r: number = ${target.spec.property}; r = 0; return riskText(r); })()`,
    });
    const problems = expectRejected(target.spec, mutant, `${target.where}别名二次赋值`);
    assert.ok(
      problems.some((problem) => problem.includes("再次赋值")),
      `${target.where}：失败信息必须指出「别名被再次赋值」，实际：\n${problems.join("\n")}`,
    );
  }
});

test("守卫自检：#377 Low —— 前缀同名类名 / 第二个徽标 / 导入别名 / `??` 等价写法", () => {
  // R371-04：前缀同名类名（`rv-risk-note`）不再被当徽标 → 找不到徽标 → 变红
  const renamed = REVIEW_PROBE({
    expression: "{riskText(item.risk)}",
    className: "rv-risk-note num",
  });
  const renameProblems = expectRejected(reviewProbeSpec, renamed, "复核页 rv-risk-note");
  assert.ok(
    renameProblems.some((problem) => problem.includes("找不到")),
    `前缀同名类名必须被判成「找不到风险徽标」，实际：\n${renameProblems.join("\n")}`,
  );
  expectRejected(
    queueProbeSpec,
    QUEUE_PROBE({ expression: "{riskText(cur.risk)}", className: "conf-badge-risk" }),
    "队列条 conf-badge-risk",
  );

  // R371-05：`item?.risk ?? 0` 是等价写法（外层已有 `item.risk !== undefined` 守卫）→ 不得误红
  expectAccepted(
    reviewProbeSpec,
    REVIEW_PROBE({ expression: "{riskText(item?.risk ?? 0)}" }),
    "复核页 item?.risk ?? 0",
  );
  expectAccepted(
    queueProbeSpec,
    QUEUE_PROBE({ expression: "{riskText(cur?.risk ?? 0)}" }),
    "队列条 cur?.risk ?? 0",
  );

  // R371-06：第二个徽标渲常量 → 变红（证据按徽标逐个要求）
  expectRejected(
    reviewProbeSpec,
    REVIEW_PROBE({
      expression: "{riskText(item.risk)}",
      secondBadge: '<span className="rv-risk num">{t("风险")} 42</span>',
    }),
    "复核页第二个徽标渲常量",
  );
  expectRejected(
    queueProbeSpec,
    QUEUE_PROBE({
      expression: "{riskText(cur.risk)}",
      secondBadge: '<span className="conf-badge">{t("风险")} 42</span>',
    }),
    "队列条第二个徽标渲常量",
  );

  // R371-07：导入别名与调用守卫口径一致（都不接受别名）→ 变红
  const aliasProblems = importProblemsOf(
    "AliasImport.tsx",
    'import { riskText as rt } from "./riskText";\n',
  );
  assert.ok(
    aliasProblems.length > 0,
    "别名导入必须被导入守卫判红（与调用守卫口径一致）",
  );
  assert.ok(
    aliasProblems.some((problem) => problem.includes("别名")),
    `导入守卫必须说明「不接受别名」，实际：\n${aliasProblems.join("\n")}`,
  );
});

// ---------- #385：评审「尾巴」——外层丢弃、遮蔽作用域、解构赋值、模板字符串、表达式类名 ----------
//
// F385-01 的洞：`renderPositionOf` 走到**第一个** JSX 表达式容器就交给
//   `reachesBadgeWithoutAttribute`，后者只查属性、不查中间节点是否仍在求值路径上。于是
//   `{cond && <b>{riskText(x)}</b>}` 里的调用被当成证据，而徽标实际渲染 `false` / 空白 / 常量。
// F385-02 的洞：`for` / `for-of` / `catch` 头部的**同名新绑定**没被当成遮蔽作用域，
//   内层赋值被误算到外层别名上（误红）。
// F385-03 的洞：解构赋值 `({ r } = x)` 没进 `isAssignmentTo`，二次赋值 fail open。
// F385-04 的洞：模板字符串 `` `${riskText(x)}` `` 与直接渲染等价，却被判红。
// F385-05 的洞：徽标 `className={"rv-risk num"}` 是合法 JSX，却被报「找不到徽标」。

/**
 * #385 F385-01：外层丢弃表达式 + 嵌套 JSX 容器（徽标实际渲染 42 / 空白）。
 * 前两条是评审点名的真实文件负向用例；后三条是评审实测的同类形态。
 */
const F385_01_FORMS = [
  {
    label: "逗号 + && 嵌套容器（评审用例）",
    expression: (property) => `{(cond && <b>{riskText(${property})}</b>), 42}`,
  },
  {
    label: "三元 + 嵌套容器（评审用例）",
    expression: (property) => `{cond ? <b>{riskText(${property})}</b> : 42}`,
  },
  {
    label: "true && + 逗号嵌套容器",
    expression: (property) => `{(true && <b>{riskText(${property})}</b>), 42}`,
  },
  {
    label: "false && 嵌套容器",
    expression: (property) => `{false && <b>{riskText(${property})}</b>}`,
  },
  {
    label: "cond && 嵌套容器",
    expression: (property) => `{cond && <b>{riskText(${property})}</b>}`,
  },
];

/** 把徽标的 className 字面量值替换成给定 JSX 表达式（保留属性名，供 F385-05 端到端用例）。 */
function mutateBadgeClassName(src, spec, expression) {
  const sf = parseSource(spec.file, src);
  const badge = collectNodes(
    sf,
    (node) => ts.isJsxElement(node) && spec.isBadge(node),
  )[0];
  assert.ok(badge, `${spec.file}: 必须能找到${spec.where}风险徽标`);
  const attribute = badge.openingElement.attributes.properties.find(
    (property) => ts.isJsxAttribute(property) && property.name.getText() === "className",
  );
  assert.ok(attribute, `${spec.file}: 徽标必须有 className 属性`);
  const initializer = attribute.initializer;
  assert.ok(initializer, `${spec.file}: className 必须有值`);
  return src.slice(0, initializer.getStart(sf)) + expression + src.slice(initializer.getEnd());
}

test("守卫自检：#385 F385-01 外层丢弃 + 嵌套容器里的调用不算证据（直接渲染仍绿）", () => {
  for (const target of R371_TARGETS) {
    for (const form of F385_01_FORMS) {
      const label = `${target.where}${form.label}`;
      const problems = expectRejected(
        target.probeSpec,
        target.probe({ expression: form.expression(target.property) }),
        label,
      );
      assert.ok(
        problems.some((problem) => problem.includes("JSX 渲染位置")),
        `${label}：失败信息必须指出调用不在 JSX 渲染位置，实际：\n${problems.join("\n")}`,
      );
    }
    // 反向探针：直接渲染 / 徽标内嵌套元素的直接渲染（仍在求值路径上）不得误红。
    expectAccepted(
      target.probeSpec,
      target.probe({ expression: `{riskText(${target.property})}` }),
      `${target.where}直接渲染`,
    );
    expectAccepted(
      target.probeSpec,
      target.probe({ expression: `<b>{riskText(${target.property})}</b>` }),
      `${target.where}徽标内嵌套元素的直接渲染`,
    );
  }
});

test("端到端 #385 F385-01：真实文件里外层丢弃 + 嵌套容器必须变红", () => {
  for (const target of R371_TARGETS) {
    for (const form of F385_01_FORMS) {
      const label = `${target.where}${form.label}`;
      const mutant = mutateRiskExpression(
        target.spec.src,
        target.spec,
        form.expression(target.spec.property),
      );
      const problems = expectRejected(target.spec, mutant, label);
      assert.ok(
        problems.some((problem) => problem.includes("JSX 渲染位置")),
        `${label}：失败信息必须指出调用不在 JSX 渲染位置，实际：\n${problems.join("\n")}`,
      );
    }
  }
});

test("守卫自检：#385 F385-02 for / for-of / catch 的同名遮蔽不得误红", () => {
  for (const target of R371_TARGETS) {
    const sources = [
      [
        "for-of 头部同名遮蔽",
        `{(() => { let r = ${target.property}; for (let r of [1, 2]) { r = 1; } return riskText(r); })()}`,
      ],
      [
        "for 头部同名遮蔽",
        `{(() => { let r = ${target.property}; for (let r = 0; r < 1; r++) {} return riskText(r); })()}`,
      ],
      [
        "catch 参数同名遮蔽",
        `{(() => { let r = ${target.property}; try { r; } catch (r) { r = 1; } return riskText(r); })()}`,
      ],
    ];
    for (const [form, expression] of sources) {
      expectAccepted(target.probeSpec, target.probe({ expression }), `${target.where}${form}`);
    }
    // 反向探针：`var` 不产生新绑定（for-of 重新赋值的仍是外层别名）→ 仍然红。
    const sameVar = `{(() => { var r = ${target.property}; for (var r of [1, 2]) { r = 1; } return riskText(r); })()}`;
    const varProblems = expectRejected(
      target.probeSpec,
      target.probe({ expression: sameVar }),
      `${target.where}var 同绑定 for-of`,
    );
    assert.ok(
      varProblems.some((problem) => problem.includes("再次赋值")),
      `${target.where}：var 同绑定必须仍报「别名被再次赋值」，实际：\n${varProblems.join("\n")}`,
    );
  }
});

test("守卫自检 + 端到端 #385 F385-03 解构赋值给别名必须变红（不再静默放行）", () => {
  for (const target of R371_TARGETS) {
    const forms = [
      [
        "对象解构赋值",
        `{(() => { let r = ${target.property}; ({ r } = { r: 0 }); return riskText(r); })()}`,
      ],
      [
        "数组解构赋值",
        `{(() => { let r = ${target.property}; [r] = [0]; return riskText(r); })()}`,
      ],
    ];
    for (const [form, expression] of forms) {
      const label = `${target.where}${form}`;
      const problems = expectRejected(
        target.probeSpec,
        target.probe({ expression }),
        label,
      );
      assert.ok(
        problems.some((problem) => problem.includes("再次赋值")),
        `${label}：失败信息必须指出「别名被再次赋值」，实际：\n${problems.join("\n")}`,
      );
    }
    // 端到端：真实文件注入对象解构赋值
    const mutant = mutateRiskExpression(
      target.spec.src,
      target.spec,
      `{(() => { let r = ${target.spec.property}; ({ r } = { r: 0 }); return riskText(r); })()}`,
    );
    const problems = expectRejected(target.spec, mutant, `${target.where}真实文件对象解构赋值`);
    assert.ok(
      problems.some((problem) => problem.includes("再次赋值")),
      `${target.where}：失败信息必须指出「别名被再次赋值」，实际：\n${problems.join("\n")}`,
    );
  }
});

test("守卫自检 + 端到端 #385 F385-04 单插值无静态文本的模板字符串不得误红", () => {
  for (const target of R371_TARGETS) {
    const template = "`${riskText(" + target.property + ")}`";
    expectAccepted(
      target.probeSpec,
      target.probe({ expression: `{${template}}` }),
      `${target.where}模板字符串包裹`,
    );
    expectAccepted(
      target.spec,
      mutateRiskExpression(target.spec.src, target.spec, `{${template}}`),
      `${target.where}真实文件模板字符串包裹`,
    );
    // 模板本身不是洗白器：插值里若仍有丢弃值的复合表达式，照旧变红。
    const conditionalInside = "`${cond ? riskText(" + target.property + ") : 42}`";
    expectRejected(
      target.probeSpec,
      target.probe({ expression: `{${conditionalInside}}` }),
      `${target.where}模板内三元丢弃调用值`,
    );
  }
});

test("守卫自检 + 端到端 #385 F385-05 表达式 className 不得报「找不到徽标」", () => {
  const classNameForms = [
    ["{...} 包裹字符串字面量", 'className={"rv-risk num"}'],
    ["全字面量拼接", 'className={"rv-risk" + " num"}'],
    ["无插值模板", "className={`rv-risk num`}"],
  ];
  for (const [form, classNameJsx] of classNameForms) {
    expectAccepted(
      reviewProbeSpec,
      REVIEW_PROBE({ expression: "{riskText(item.risk)}", classNameJsx }),
      `复核页${form}`,
    );
    expectAccepted(
      RISK_RENDER_CASES[0],
      mutateBadgeClassName(
        RISK_RENDER_CASES[0].src,
        RISK_RENDER_CASES[0],
        classNameJsx.replace(/^className=/, ""),
      ),
      `复核页真实文件${form}`,
    );
  }
  expectAccepted(
    queueProbeSpec,
    QUEUE_PROBE({ expression: "{riskText(cur.risk)}", classNameJsx: 'className={"conf-badge"}' }),
    "队列条表达式 className",
  );
  expectAccepted(
    RISK_RENDER_CASES[1],
    mutateBadgeClassName(RISK_RENDER_CASES[1].src, RISK_RENDER_CASES[1], '{"conf-badge"}'),
    "队列条真实文件表达式 className",
  );

  // fail-closed：含动态部分的 className 无法静态识别 → 响亮「找不到徽标」，并提示 className 限制。
  const dynamicProblems = expectRejected(
    reviewProbeSpec,
    REVIEW_PROBE({
      expression: "{riskText(item.risk)}",
      classNameJsx: 'className={"rv-risk" + (flag ? " num" : "")}',
    }),
    "复核页动态 className",
  );
  assert.ok(
    dynamicProblems.some(
      (problem) => problem.includes("找不到") && problem.includes("className"),
    ),
    `动态 className 必须报「找不到徽标」并提示 className 限制，实际：\n${dynamicProblems.join("\n")}`,
  );
});

// ---------- #394：评审残余 5 条 Low（var 口径 / 解构赋值 / 解构遮蔽 / 逐层正向夹具 / 三分支夹具） ----------
//
// F391-01：块级 `var` 被当成同名新绑定（`declaresNameInScope` 的块扫描不区分 var / let），
//   于是嵌套块里只要出现 `var r`，整块被跳过，块内对**同一 var 绑定**的 `r = 0` 不再计入
//   ⇒ fail open。修法：块扫描只认 `NodeFlags.BlockScoped`（let/const）；函数边界单独识别
//   函数级 var / function 声明。
// F391-02：`for ({ r } of xs)` / `for ([r] of xs)` 是**赋值**（不是声明），for-of/for-in
//   分支只认裸标识符 ⇒ fail open。修法：左值走 `destructuringTargets`（var 头部按函数级
//   绑定判定；let/const 头部已在遮蔽边界提前跳过）。
// F391-03：解构**声明**（`for (const { r } of …)` / `catch ({ r })`）没被识别成同名新绑定，
//   合法写法被误判「外层别名被再次赋值」。修法：绑定名从 BindingName 递归收集
//   （对象 / 数组解构、默认值、rest）。
// F391-04：逐层校验缺正向夹具——把 step 3 改成「只看第一层」（`return parent === badge`）
//   后旧 23 条全绿。补 `{}` 括号 / `as` / 返回 JSX 的 IIFE 三类多层等价写法（必须绿）。
// F391-05：`destructuringTargets` 的 `{ a: r }` / `[r = 0]` / `...rest` 三分支无夹具。

test("守卫自检 + 端到端 #394 F391-01 块内 var 同名是同一绑定，真实二次赋值必须变红", () => {
  for (const target of R371_TARGETS) {
    const expression = `{(() => { var r = ${target.property}; { var r; r = 0; } return riskText(r); })()}`;
    const label = `${target.where}块内 var 同绑定 + 二次赋值`;
    const problems = expectRejected(
      target.probeSpec,
      target.probe({ expression }),
      label,
    );
    assert.ok(
      problems.some((problem) => problem.includes("再次赋值")),
      `${label}：块内 var 是同一函数级绑定，必须报「别名被再次赋值」，实际：\n${problems.join("\n")}`,
    );
    const mutantProblems = expectRejected(
      target.spec,
      mutateRiskExpression(target.spec.src, target.spec, expression),
      `${label}（真实文件）`,
    );
    assert.ok(
      mutantProblems.some((problem) => problem.includes("再次赋值")),
      `${label}（真实文件）：必须报「别名被再次赋值」，实际：\n${mutantProblems.join("\n")}`,
    );
    // 等价写法：嵌套函数里的同名 `var` 是**另一个函数作用域**的绑定，不得算到外层别名头上。
    expectAccepted(
      target.probeSpec,
      target.probe({
        expression: `{(() => { let r = ${target.property}; (() => { var r = 0; r = 1; })(); return riskText(r); })()}`,
      }),
      `${target.where}嵌套函数 var 同名遮蔽`,
    );
  }
});

test("守卫自检 + 端到端 #394 F391-02 for-of / for-in 的解构赋值目标必须判红", () => {
  for (const target of R371_TARGETS) {
    const forms = [
      [
        "for-of 对象解构赋值",
        `{(() => { let r = ${target.property}; for ({ r } of [{ r: 0 }]) {} return riskText(r); })()}`,
      ],
      [
        "for-in 对象解构赋值",
        `{(() => { let r = ${target.property}; for ({ r } in { k: 0 }) {} return riskText(r); })()}`,
      ],
      [
        "for-of 数组解构赋值",
        `{(() => { let r = ${target.property}; for ([r] of [[0]]) {} return riskText(r); })()}`,
      ],
    ];
    for (const [form, expression] of forms) {
      const label = `${target.where}${form}`;
      const problems = expectRejected(target.probeSpec, target.probe({ expression }), label);
      assert.ok(
        problems.some((problem) => problem.includes("再次赋值")),
        `${label}：解构赋值目标必须报「别名被再次赋值」，实际：\n${problems.join("\n")}`,
      );
    }
    const [form, expression] = forms[0];
    const mutantProblems = expectRejected(
      target.spec,
      mutateRiskExpression(target.spec.src, target.spec, expression),
      `${target.where}真实文件${form}`,
    );
    assert.ok(
      mutantProblems.some((problem) => problem.includes("再次赋值")),
      `${target.where}真实文件${form}：必须报「别名被再次赋值」，实际：\n${mutantProblems.join("\n")}`,
    );
  }
});

test("守卫自检 #394 F391-03 for / catch 的解构声明遮蔽不得误红", () => {
  for (const target of R371_TARGETS) {
    const sources = [
      [
        "for-of 对象解构声明遮蔽",
        `{(() => { let r = ${target.property}; for (const { r } of [{ r: 0 }]) { r = 1; } return riskText(r); })()}`,
      ],
      [
        "for-of 数组解构声明遮蔽",
        `{(() => { let r = ${target.property}; for (const [r] of [[0]]) { r = 1; } return riskText(r); })()}`,
      ],
      [
        "catch 对象解构参数遮蔽",
        `{(() => { let r = ${target.property}; try { r; } catch ({ r }) { r = 1; } return riskText(r); })()}`,
      ],
      [
        "catch 数组解构参数遮蔽",
        `{(() => { let r = ${target.property}; try { r; } catch ([r]) { r = 1; } return riskText(r); })()}`,
      ],
      [
        "嵌套块解构声明遮蔽",
        `{(() => { let r = ${target.property}; { const { r } = { r: 0 }; r = 1; } return riskText(r); })()}`,
      ],
    ];
    for (const [form, expression] of sources) {
      expectAccepted(target.probeSpec, target.probe({ expression }), `${target.where}${form}`);
    }
  }
});

test("守卫自检 + 端到端 #394 F391-04 多层保值包装（括号 / as / 返回 JSX 的 IIFE）不得误红", () => {
  for (const target of R371_TARGETS) {
    const forms = [
      ["括号包裹嵌套元素", `{(<b>{riskText(${target.property})}</b>)}`],
      ["as 包裹嵌套元素", `{(<b>{riskText(${target.property})}</b>) as unknown}`],
      ["返回 JSX 的 IIFE", `{(() => <b>{riskText(${target.property})}</b>)()}`],
      ["括号 + as 多层包裹", `{((((<b>{riskText(${target.property})}</b>) as unknown)))}`],
    ];
    for (const [form, expression] of forms) {
      const label = `${target.where}${form}`;
      expectAccepted(target.probeSpec, target.probe({ expression }), label);
      expectAccepted(
        target.spec,
        mutateRiskExpression(target.spec.src, target.spec, expression),
        `${label}（真实文件）`,
      );
    }
  }
});

test("守卫自检 #394 F391-05 解构三分支（{ a: r } / [r = 0] / ...rest）必须判红", () => {
  for (const target of R371_TARGETS) {
    const forms = [
      [
        "对象属性重命名 { a: r }",
        `{(() => { let r = ${target.property}; ({ a: r } = { a: 0 }); return riskText(r); })()}`,
      ],
      [
        "数组默认值 [r = 0]",
        `{(() => { let r = ${target.property}; [r = 0] = []; return riskText(r); })()}`,
      ],
      [
        "数组 rest [...r]",
        `{(() => { let r = ${target.property}; [...r] = []; return riskText(r); })()}`,
      ],
      [
        "对象 rest { ...r }",
        `{(() => { let r = ${target.property}; ({ ...r } = {}); return riskText(r); })()}`,
      ],
    ];
    for (const [form, expression] of forms) {
      const label = `${target.where}${form}`;
      const problems = expectRejected(target.probeSpec, target.probe({ expression }), label);
      assert.ok(
        problems.some((problem) => problem.includes("再次赋值")),
        `${label}：解构赋值目标必须报「别名被再次赋值」，实际：\n${problems.join("\n")}`,
      );
    }
  }
});

// ---------- #400：review-400 的 2 条 Low —— 本轮新增行为零夹具 ----------
//
// F400-01：`isAssignmentTo` 的 `for (var …)` 头部分支把「空循环体」也算作赋值（var 不产生
//   新绑定，循环头本身就在写同一函数级变量）。此前只有循环体内再写一次 `r = 1` 的用例，
//   把该分支改成 `return false` 仍 28/28 全绿 ⇒ 分支零覆盖。补两条**空循环体**必须红。
// F400-02：`functionScopeDeclaresName` 对 method / constructor / accessor 的函数级 `var`
//   建模（`isFunctionScope` 含方法 / 访问器）；缺夹具时删掉该扫描不会变红。
// F400-03：参数解构（`({ r }) => …` / `([r]) => …`）经 `bindingDeclares` 进入遮蔽集合；
//   只认标识符的参数扫描会把它误判成外层别名被赋值。
// F400-04：嵌套函数内的**函数声明名**（`function r() {}`）也是同名新绑定；删掉该识别后，
//   函数体里的 `r = 0` 会被误算到外层别名头上。

test("守卫自检 #400 F400-01 for (var …) 头部的空循环体也必须判红", () => {
  for (const target of R371_TARGETS) {
    const forms = [
      [
        "for-of var 头部空循环体",
        `{(() => { var r = ${target.property}; for (var r of [0]) {} return riskText(r); })()}`,
      ],
      [
        "for-of var 解构头部空循环体",
        `{(() => { var r = ${target.property}; for (var { r } of [{ r: 0 }]) {} return riskText(r); })()}`,
      ],
    ];
    for (const [form, expression] of forms) {
      const label = `${target.where}${form}`;
      const problems = expectRejected(target.probeSpec, target.probe({ expression }), label);
      assert.ok(
        problems.some((problem) => problem.includes("再次赋值")),
        `${label}：for (var …) 头部就是同一函数级变量的赋值，必须报「别名被再次赋值」，实际：\n${problems.join("\n")}`,
      );
    }
  }
});

test("守卫自检 #400 F400-02 method / constructor / accessor 的函数级 var 遮蔽不得误红", () => {
  for (const target of R371_TARGETS) {
    const sources = [
      [
        "method 内 var",
        `{(() => { let r = ${target.property}; class C { m() { var r; r = 1; } } new C().m(); return riskText(r); })()}`,
      ],
      [
        "constructor 内 var",
        `{(() => { let r = ${target.property}; class C { constructor() { var r; r = 1; } } new C(); return riskText(r); })()}`,
      ],
      [
        "accessor 内 var",
        `{(() => { let r = ${target.property}; const o = { get x() { var r; r = 1; return 0; } }; o.x; return riskText(r); })()}`,
      ],
    ];
    for (const [form, expression] of sources) {
      expectAccepted(target.probeSpec, target.probe({ expression }), `${target.where}${form}`);
    }
  }
});

test("守卫自检 #400 F400-03 参数解构遮蔽不得误红", () => {
  for (const target of R371_TARGETS) {
    const sources = [
      [
        "对象参数解构",
        `{(() => { let r = ${target.property}; (({ r }) => { r = 1; })({ r: 0 }); return riskText(r); })()}`,
      ],
      [
        "数组参数解构",
        `{(() => { let r = ${target.property}; (([r]) => { r = 1; })([0]); return riskText(r); })()}`,
      ],
    ];
    for (const [form, expression] of sources) {
      expectAccepted(target.probeSpec, target.probe({ expression }), `${target.where}${form}`);
    }
  }
});

test("守卫自检 #400 F400-04 函数声明名遮蔽不得误红", () => {
  for (const target of R371_TARGETS) {
    const expression =
      `{(() => { let r = ${target.property}; function inner() { function r() {} r = 0; } ` +
      "inner(); return riskText(r); })()}";
    expectAccepted(target.probeSpec, target.probe({ expression }), `${target.where}函数声明名遮蔽`);
  }
});

// ---------- #400 M1/M2/L1/L2/L3：评审 §三 的 5 条（fail-open / 回归 / 补夹具） ----------
//
// R400-M1（Medium，fail-open）：`riskTextShadowProblems` 只认标识符绑定名，于是
//   `const { riskText } = helpers;` 这类**解构声明**遮蔽导入后，徽标里的 `riskText(…)`
//   仍被当成证据。修法：绑定名走 `bindingDeclares`（解构 / catch 绑定一并识别）。
// R400-M2（Medium，回归）：`functionScopeDeclaresName` 把函数体内**任意**函数声明都当成
//   函数级绑定；模块（严格模式）里块内 `function r() {}` 是块级绑定，不遮蔽外层变量。
//   当成函数级绑定会整段跳过嵌套函数 → 漏掉块外对**外层别名**的二次赋值（fail open）。
//   修法：只有函数体直接子节点的函数声明才是函数级绑定；块级函数声明交给块扫描。
// R400-L1（Low，fail-open）：同函数作用域 `var r = 0` 再声明并带初始化式会覆盖别名，
//   旧实现只看 `r = …` 赋值形态 ⇒ 放行。修法：`var` 再声明带初始化式按二次赋值处理。
// R400-L2（Low，fail-open）：`((r) => riskText(r))(42)` 里内层参数遮蔽外层别名，调用
//   不是关于导入 riskText 的证据。修法：向外找别名时先看内层函数是否绑定了同名参数 /
//   函数级 var（含块内 `var`）。
// R400-L3（Low）：method / constructor / accessor 的参数遮蔽没有夹具（删掉
//   `isFunctionScope` 的方法 / 访问器分支仍然全绿）⇒ 补必须绿的用例，防止修 R400-L2
//   时过度扩张（把内层参数一律当成「外层别名被赋值」而误红）。

/** 在探针首行 import 之后插入一段文件内代码（用于构造「文件内重定义 riskText」）。 */
function withLeadingShadow(src, snippet) {
  const end = src.indexOf("\n");
  assert.ok(end > 0, "探针源码首行必须是 import 语句");
  return `${src.slice(0, end + 1)}${snippet}\n${src.slice(end + 1)}`;
}

test("守卫自检 #400 R400-M1 解构声明 / catch 绑定遮蔽 riskText 必须变红", () => {
  const shadowForms = [
    ["对象解构声明", "const { riskText } = helpers;"],
    ["对象解构重命名", "const { format: riskText } = helpers;"],
    ["数组解构声明", "const [riskText] = helpers;"],
    ["catch 对象解构参数", "try { throw helpers; } catch ({ riskText }) {}"],
  ];
  for (const target of R371_TARGETS) {
    for (const [form, snippet] of shadowForms) {
      const label = `${target.where}${form}`;
      const src = withLeadingShadow(
        target.probe({ expression: `{riskText(${target.property})}` }),
        snippet,
      );
      const problems = expectRejected(target.probeSpec, src, label);
      assert.ok(
        problems.some((problem) => problem.includes("遮蔽导入")),
        `${label}：文件内重定义 riskText 必须被单独指认，实际：\n${problems.join("\n")}`,
      );
    }
  }
});

test("守卫自检 #400 R400-M2 块级函数声明不遮蔽外层别名（块外二次赋值必须红），同块赋值属块级绑定（必须绿）", () => {
  for (const target of R371_TARGETS) {
    // 必须红：`function r() {}` 在严格模式下是 if 块的块级绑定；块外的 `r = 0` 写的仍是
    // 外层别名（旧实现把它当成函数级遮蔽 → 整段嵌套函数被跳过 → 静默放行）。
    const redExpression =
      `{(() => { let r = ${target.property}; ` +
      `(() => { if (flag) { function r() {} } r = 0; })(); return riskText(r); })()}`;
    const redLabel = `${target.where}块级函数声明 + 块外二次赋值`;
    const problems = expectRejected(
      target.probeSpec,
      target.probe({ expression: redExpression }),
      redLabel,
    );
    assert.ok(
      problems.some((problem) => problem.includes("再次赋值")),
      `${redLabel}：块级函数声明不得遮蔽外层别名，必须报「别名被再次赋值」，实际：\n${problems.join("\n")}`,
    );
    // 必须绿：赋值与块级函数声明在**同一个块**里 → 写的是块级绑定，不是外层别名。
    expectAccepted(
      target.probeSpec,
      target.probe({
        expression:
          `{(() => { let r = ${target.property}; { function r() {} r = 0; } ` +
          "return riskText(r); })()}",
      }),
      `${target.where}同块内的块级函数绑定`,
    );
  }
});

test("守卫自检 #400 R400-L1 同函数作用域 var 再声明并带初始化式必须判红（var 别名自身不得误红）", () => {
  for (const target of R371_TARGETS) {
    const forms = [
      [
        "嵌套块 var 再声明",
        `{(() => { var r = ${target.property}; { var r = 0; } return riskText(r); })()}`,
      ],
      [
        "for 头部 var 再声明",
        `{(() => { var r = ${target.property}; for (var r = 0; false; ) {} return riskText(r); })()}`,
      ],
    ];
    for (const [form, expression] of forms) {
      const label = `${target.where}${form}`;
      const problems = expectRejected(target.probeSpec, target.probe({ expression }), label);
      assert.ok(
        problems.some((problem) => problem.includes("再次赋值")),
        `${label}：var 再声明带初始化式会覆盖别名，必须报「别名被再次赋值」，实际：\n${problems.join("\n")}`,
      );
    }
    // 边界：`var` 别名自身的声明带初始化式，不得被当成「再声明」→ 必须绿。
    expectAccepted(
      target.probeSpec,
      target.probe({
        expression: `{(() => { var r = ${target.property}; return riskText(r); })()}`,
      }),
      `${target.where}var 别名自身声明`,
    );
  }
});

test("守卫自检 #400 R400-L2 嵌套函数参数 / 函数级 var 遮蔽外层别名必须判红", () => {
  for (const target of R371_TARGETS) {
    const forms = [
      [
        "嵌套箭头参数遮蔽",
        `{(() => { const r = ${target.property}; return ((r: number) => riskText(r))(42); })()}`,
      ],
      [
        "嵌套函数块内 var 遮蔽",
        `{(() => { const r = ${target.property}; return (() => { { var r; } return riskText(r); })(); })()}`,
      ],
    ];
    for (const [form, expression] of forms) {
      const label = `${target.where}${form}`;
      const problems = expectRejected(target.probeSpec, target.probe({ expression }), label);
      assert.ok(
        problems.some((problem) => problem.includes(`条目自己的 ${target.property}`)),
        `${label}：内层同名绑定的调用不是关于导入 riskText 的证据，实际：\n${problems.join("\n")}`,
      );
    }
  }
});

test("守卫自检 #400 R400-L3 method / constructor / accessor 参数遮蔽不得误红", () => {
  for (const target of R371_TARGETS) {
    const sources = [
      [
        "method 参数",
        `{(() => { let r = ${target.property}; class C { m(r: number) { r = 1; } } ` +
          "new C().m(0); return riskText(r); })()}",
      ],
      [
        "constructor 参数",
        `{(() => { let r = ${target.property}; class C { constructor(r: number) { r = 1; } } ` +
          "new C(0); return riskText(r); })()}",
      ],
      [
        "setter 参数",
        `{(() => { let r = ${target.property}; const o = { set x(r: number) { r = 1; } }; ` +
          "o.x = 0; return riskText(r); })()}",
      ],
    ];
    for (const [form, expression] of sources) {
      expectAccepted(target.probeSpec, target.probe({ expression }), `${target.where}${form}`);
    }
  }
});

// ---------- #406：review-403 R1/R2/R4（块级 function/class 调用解析 + 两处误红边界） ----------
//
// R1（Low，fail-open）：块内 `function r() {}` / `class r {}` 声明之后，块内 `riskText(r)`
//   的 `r` 指向**块级绑定**；旧实现只认变量声明，继续向外解析到外层别名 `const r = item.risk`
//   ⇒ 把「徽标没有渲染条目 risk」判成合法。修法：`findBinding` 在语句容器里识别同名
//   function / class 声明（块级绑定），命中即停在块内、不向外找别名。
//   双向探针：同一文件块外对别名的真实使用必须仍按既有语义解析（防止一刀切放行）。
// R2（Low，fail-closed）：同一作用域 `var r = item.risk; var r = item.risk;` 重复 `var`
//   初始化，旧实现把第二次声明当「覆盖别名」判红。**第 1 轮**曾按「初始化式文本相同 ⇒ 不判红」
//   放宽（当作等价写法放行），**第 2 轮按独立评审 rev-408 的 F-1 撤回**：文本相同 ≠ 值相同
//   （两次声明之间基对象可被改写 / 基名可被块级绑定遮蔽 / 基名可被重新赋值，运行时取值**可能**
//   已不是条目自己的 risk，也可能恰好相同；守卫不追踪这些变化），那样放行等于新引入 fail-open）。
//   第 3 轮按 **#416** 只交付**可证安全窄口**：两侧初始化式都是无副作用字面量且逐字文本相同时
//   才不判「覆盖别名」（`0` / `"x"` / `true` / `null` / 无插值模板）；非字面量（含
//   `var r = item.risk; var r = item.risk;`）仍有意误红，已登记在文件头「已知误红边界」。
// R4（Low，fail-closed）：`((r) => riskText(r))(r)` 同名参数透传，实参恰是外层别名；旧实现
//   一律把嵌套参数遮蔽当「不是证据」判红。修法：仅在**立即调用**且参数未被重新赋值时，把
//   参数解析到对应的调用实参；`(…)(42)` 等其它实参仍判红。
//
// ---------- 变异实测记录（#406 第 2 轮 + #416 第 3 轮；本文件共 47 条，
//            未变异时 `tests 47 / pass 47 / fail 0`） ----------
//
// 命令：`cd web; node --test scripts/zz-mut.mjs`（把本文件复制成 `zz-mut.mjs`，每次只改一处，
// 跑完删除；不改本文件）。`#416` 的 6 条新用例（R2×4、R1×1、R4×1）加入后，计数为**实跑重算**，
// 不沿用第 2 轮的 41 条口径。
//   M1 回退 `findBinding` 的块级 function/class 遮蔽停查找 → **45 pass / 2 fail**
//      （「#406 R403-R1 块内 function/class 声明后的同名调用」+「#416 R1 声明在调用之后 /
//        switch 分支」）
//   M2 回退 IIFE 参数→实参映射（`parameterArgumentOf` → null）→ **45 pass / 2 fail**
//      （「#406 R403-R4 同名参数透传」+「#416 R4 参数索引 / 嵌套立即调用」）
//   M3 回退 `declaresNameInScope` 的块级声明扫描（function + class 整行）→ **45 pass / 2 fail**
//      （既有「#400 R400-M2」绿用例 + 「#406 R403-R1 块级绑定内的同名赋值」）
//   M4 只回退 class 一半（`statementBindsName` 不认 class）→ **44 pass / 3 fail**
//      （「#406 R403-R1 块内 function/class 声明后的同名调用」+「#406 R403-R1 块级绑定内的
//        同名赋值」+「#416 R1 声明在调用之后（class TDZ）/ switch」）
//   M5 去掉 `var` 再声明判定（`isVarRedeclaration` 恒 false）→ **44 pass / 3 fail**
//      （既有「#400 R400-L1」+「#406 R403-R2」+「#416 R2 窄口之外仍判红」）
//   M6 把第 1 轮撤回的「初始化式文本相同即放行」加回来 → **45 pass / 2 fail**
//      （「#406 R403-R2」（F-1 反例探针）+「#416 R2 窄口之外仍判红」——即那次 fail-open 会被
//        两处回归钉抓住）
//   M7 删掉 #416 字面量同值放宽分支 → **45 pass / 2 fail**
//      （仅 #416 的两条 R2 用例：「判定器 must-be-green」+「不再报『覆盖别名』」——即放宽本身
//        被独立探针钉住；这也是「删掉对应判定必须变红」的直接证据）
//   M8 放宽去掉「逐字文本相同」比较（只判两侧都是字面量）→ **46 pass / 1 fail**
//      （仅「#416 R2 窄口之外仍判红」，`0` vs `0x0` 那一条——证明「同文本」是承重条件）
//   M9 `statementListsOf` 不认 `CaseBlock`（删掉 switch 分支的语句列表）→ **46 pass / 1 fail**
//      （仅「#416 R1 …或 switch 分支内…」——证明该新探针不是旧 R1 用例的重复覆盖）
//   M10 `parameterArgumentOf` 固定取第 0 个实参（忽略参数索引）→ **46 pass / 1 fail**
//      （仅「#416 R4 …参数索引 / 嵌套立即调用…」——证明实参索引映射被单独钉住）


test("守卫自检 #406 R403-R1 块内 function/class 声明后的同名调用不得解析成外层别名", () => {
  for (const target of R371_TARGETS) {
    const redForms = [
      [
        "块内 function 声明遮蔽调用",
        `{(() => { const r = ${target.property}; { function r() { return 42; } ` +
          "return riskText(r); } })()}",
      ],
      [
        "块内 class 声明遮蔽调用",
        `{(() => { const r = ${target.property}; { class r {} return riskText(r); } })()}`,
      ],
    ];
    for (const [form, expression] of redForms) {
      const label = `${target.where}${form}`;
      const problems = expectRejected(target.probeSpec, target.probe({ expression }), label);
      assert.ok(
        problems.some((problem) => problem.includes(`条目自己的 ${target.property}`)),
        `${label}：块内同名 function/class 指向块级绑定，不得当成外层别名使用，实际：\n${problems.join("\n")}`,
      );
      // 更强的区分性断言：实参**没有被解析回条目路径**（解析结果停在标识符文本 `r`），
      // 而不是「只是消息里提到了条目路径」（#406 评审 F-4）。
      assert.ok(
        problems.some((problem) => problem.includes("实际解析为 r")),
        `${label}：实参必须停在标识符「r」（未被解析成别名），实际：\n${problems.join("\n")}`,
      );
    }
    // 双向探针：块内声明不遮蔽**块外**的同名调用，块外对别名的真实使用仍必须解析成功。
    const greenForms = [
      [
        "块外调用（块内 function 声明不遮蔽块外）",
        `{(() => { const r = ${target.property}; { function r() { return 42; } } ` +
          "return riskText(r); })()}",
      ],
      [
        "块外调用（块内 class 声明不遮蔽块外）",
        `{(() => { const r = ${target.property}; { class r {} } return riskText(r); })()}`,
      ],
    ];
    for (const [form, expression] of greenForms) {
      expectAccepted(target.probeSpec, target.probe({ expression }), `${target.where}${form}`);
    }
  }
});

test("守卫自检 #406 R403-R1 块级 function/class 绑定内的同名赋值不得算到外层别名", () => {
  for (const target of R371_TARGETS) {
    // 类体里的 `r` 指向类声明自身；类体内的赋值写的是类绑定，不影响外层别名 → 必须绿。
    expectAccepted(
      target.probeSpec,
      target.probe({
        expression:
          `{(() => { const r = ${target.property}; ` +
          "{ class r { m() { r = 1; } } } return riskText(r); })()}",
      }),
      `${target.where}类体内同名赋值`,
    );
    // 双向探针：块外对该绑定的赋值写的仍是外层别名 → 必须红（不得把块级 class 整体放行）。
    const problems = expectRejected(
      target.probeSpec,
      target.probe({
        expression:
          `{(() => { const r = ${target.property}; { class r {} } r = 0; ` +
          "return riskText(r); })()}",
      }),
      `${target.where}块级 class 声明 + 块外二次赋值`,
    );
    assert.ok(
      problems.some((problem) => problem.includes("再次赋值")),
      `${target.where}：块外赋值仍必须报「别名被再次赋值」，实际：\n${problems.join("\n")}`,
    );
  }
});

test("守卫自检 #406 R403-R2 同作用域重复 var 初始化必须仍判红（已知误红边界）", () => {
  for (const target of R371_TARGETS) {
    // 回归钉：同作用域重复 `var` 带初始化式 = 覆盖别名，**判红**是刻意的 fail-closed 选择
    // （#406 评审 F-1：守卫不追踪两次声明之间的值变化，文本相同 ≠ 值相同）。
    const sameInit = expectRejected(
      target.probeSpec,
      target.probe({
        expression:
          `{(() => { var r = ${target.property}; var r = ${target.property}; ` +
          "return riskText(r); })()}",
      }),
      `${target.where}重复 var 初始化（初始化式文本相同）`,
    );
    assert.ok(
      sameInit.some((problem) => problem.includes("再次赋值")),
      `${target.where}：重复 var 初始化必须报「别名被再次赋值」，实际：\n${sameInit.join("\n")}`,
    );
    // 下面三条形态的作用（#406 评审 R2-1 的事实核对，Node 实跑 6 个「形态 × 目标」组合）：
    //   ① 钉住「重复 `var` 一律判红」的 **fail-closed 口径**；
    //   ② 作为 **M6 回归钉**——把第 1 轮撤回的「初始化式文本相同即放行」加回来时，
    //      **只有本条**测试变红。
    // 这三条**不是**「每条都是取值泄漏」的证明——别名路径用的是 `${target.property}`
    // （复核页 `item.risk` / 队列条 `cur.risk`），而「改写 / 遮蔽 / 重新赋值」三处写死了名字
    // `item`，所以：
    //   - 队列条目标（基名 `cur`）：作用域里根本没有 `item` → form1 / form3 运行时
    //     ReferenceError；form2 遮蔽的是**与基名无关**的名字，`var r = cur.risk` 仍是条目自己
    //     的 risk ⇒ 三个形态在队列条目标下都**不构成取值变化**；
    //   - 复核页目标（基名 `item`）：form1 把**条目自己**的 risk 改成 99，之后渲染的 99 就是
    //     条目当前 risk ⇒ 不构成绕过（守卫此处判红属过度保守）；form2（块级 `const item` 遮蔽）
    //     让别名读到 99 ≠ 条目 risk ⇒ 真正的取值泄漏反例；form3（`item = { risk: 99 }` 让局部
    //     绑定改指到别的对象）同样读到 99 ≠ 原条目 risk ⇒ 也是取值泄漏。
    // 结论（这才是本组探针真正断言的东西）：守卫对「重复 `var`」一律判红是刻意的
    // fail-closed 口径，**不能**靠「初始化式文本相同」来放宽（#406 评审 F-1）。
    const counterForms = [
      [
        "基对象在两次声明之间被改写",
        `{(() => { var r = ${target.property}; item.risk = 99; ` +
          `var r = ${target.property}; return riskText(r); })()}`,
      ],
      [
        "基名被块级绑定遮蔽",
        `{(() => { var r = ${target.property}; { const item = { risk: 99 }; ` +
          `var r = ${target.property}; } return riskText(r); })()}`,
      ],
      [
        "基名被重新赋值",
        `{(() => { var r = ${target.property}; item = { risk: 99 }; ` +
          `var r = ${target.property}; return riskText(r); })()}`,
      ],
    ];
    for (const [form, expression] of counterForms) {
      const label = `${target.where}重复 var 反例：${form}`;
      const problems = expectRejected(target.probeSpec, target.probe({ expression }), label);
      assert.ok(
        problems.some((problem) => problem.includes("再次赋值")),
        `${label}：必须报「别名被再次赋值」，实际：\n${problems.join("\n")}`,
      );
    }
  }
});

test("守卫自检 #406 R403-R4 同名参数透传（IIFE 实参就是别名）不得误红", () => {
  for (const target of R371_TARGETS) {
    expectAccepted(
      target.probeSpec,
      target.probe({
        expression:
          `{(() => { const r = ${target.property}; ` +
          "return ((r: number) => riskText(r))(r); })()}",
      }),
      `${target.where}同名参数透传`,
    );
    // 反向探针：IIFE 实参不是别名（常量）时，参数遮蔽仍不得算证据。
    const constantProblems = expectRejected(
      target.probeSpec,
      target.probe({
        expression:
          `{(() => { const r = ${target.property}; ` +
          "return ((r: number) => riskText(r))(42); })()}",
      }),
      `${target.where}同名参数透传常量实参`,
    );
    assert.ok(
      constantProblems.some((problem) => problem.includes(`条目自己的 ${target.property}`)),
      `${target.where}：IIFE 实参是常量时仍必须判红，实际：\n${constantProblems.join("\n")}`,
    );
    // 反向探针：参数在函数体内被重新赋值 ⇒ 不再是别名的透传。
    const reassignedProblems = expectRejected(
      target.probeSpec,
      target.probe({
        expression:
          `{(() => { const r = ${target.property}; ` +
          "return ((r: number) => { r = 0; return riskText(r); })(r); })()}",
      }),
      `${target.where}同名参数被重新赋值`,
    );
    assert.ok(
      reassignedProblems.some((problem) => problem.includes("再次赋值")),
      `${target.where}：参数被重新赋值时必须报「别名被再次赋值」，实际：\n${reassignedProblems.join("\n")}`,
    );
  }
});

// ---------- #416：R2 收紧版（「字面量同值」可证安全窄口） ----------
//
// #406 第 1 轮曾按「初始化式文本相同即放行」，被 rev-408 F-1 否决（文本相同 ≠ 值相同）。
// #416 只允许「别名声明与同名再声明的初始化式**都是无副作用字面量**且**逐字文本相同**」
// 这一窄口。下面三组探针分别钉住：
//   1. 判定器层面放宽确实生效（删除放宽分支 → 本组变红）；
//   2. 窄口之外的 var 再声明仍判「覆盖别名」（`f()` / 含插值模板 / `0` vs `1` / `0` vs `0x0` /
//      `var r = item.risk` 再声明 / 成员访问 vs 字面量）；
//   3. 放宽不会 fail-open：字面量别名解析不回条目路径，徽标整体仍判红（只是不再报「覆盖别名」）。

test("守卫自检 #416 R2 字面量同值 var 再声明不再算「覆盖别名」（判定器 must-be-green）", () => {
  const literals = [
    ["数字 0", "0"],
    ["字符串 \"x\"", '"x"'],
    ["true", "true"],
    ["null", "null"],
    ["无插值模板 `tpl`", "`tpl`"],
  ];
  const lines = ["function f() {"];
  literals.forEach(([, text], index) => {
    lines.push(`  var v${index} = ${text};`, `  var v${index} = ${text};`);
  });
  lines.push("}");
  const sf = parseSource("R2LiteralProbe.tsx", lines.join("\n"));
  const declarations = collectNodes(sf, ts.isVariableDeclaration).filter((decl) =>
    ts.isIdentifier(decl.name),
  );
  literals.forEach(([label, text], index) => {
    const name = `v${index}`;
    const pair = declarations.filter((decl) => decl.name.text === name);
    assert.equal(pair.length, 2, `${label}：探针必须有两个同名 var 声明`);
    assert.equal(pair[0].initializer.getText(), text, `${label}：初始化式必须是字面量 ${text}`);
    assert.equal(
      isVarRedeclaration(pair[1], name, pair[0]),
      false,
      `${label}：字面量同值再声明不得判成「覆盖别名」（删掉 #416 放宽分支这里会变红）`,
    );
  });
});

test("守卫自检 #416 R2 窄口之外的 var 再声明仍判「覆盖别名」（must-be-red）", () => {
  const cases = [
    ["调用结果文本相同", "var r = f();", "var r = f();"],
    ["含插值模板文本相同", "var r = `x${1}`;", "var r = `x${1}`;"],
    ["0 vs 1", "var r = 0;", "var r = 1;"],
    ["0 vs 0x0（同值不同文本）", "var r = 0;", "var r = 0x0;"],
    ["true vs \"true\"", "var r = true;", 'var r = "true";'],
    ["别名来源再声明（#406 有意误红）", "var r = item.risk;", "var r = item.risk;"],
    ["成员访问 vs 字面量", "var r = item.risk;", "var r = 0;"],
  ];
  for (const [label, first, second] of cases) {
    const sf = parseSource("R2RedProbe.tsx", `function f() {\n  ${first}\n  ${second}\n}`);
    const pair = collectNodes(sf, ts.isVariableDeclaration).filter(
      (decl) => ts.isIdentifier(decl.name) && decl.name.text === "r",
    );
    assert.equal(pair.length, 2, `${label}：探针必须有两个同名 var 声明`);
    assert.equal(
      isVarRedeclaration(pair[1], "r", pair[0]),
      true,
      `${label}：不属于「字面量同值」窄口，必须仍判「覆盖别名」（否则就是 #406 评审 F-1 的 fail-open）`,
    );
  }
});

test("守卫自检 #416 R2 字面量同值窄口不 fail-open：常量实参的徽标仍判红（不再报「覆盖别名」）", () => {
  for (const target of R371_TARGETS) {
    const problems = expectRejected(
      target.probeSpec,
      target.probe({ expression: "{(() => { var r = 0; var r = 0; return riskText(r); })()}" }),
      `${target.where}字面量同值再声明后的常量实参`,
    );
    assert.ok(
      !problems.some((problem) => problem.includes("再次赋值")),
      `${target.where}：字面量同值再声明不得再报「别名被再次赋值」（#416），实际：\n${problems.join("\n")}`,
    );
    assert.ok(
      problems.some((problem) => problem.includes(`条目自己的 ${target.property}`)),
      `${target.where}：常量实参仍必须判红（放宽不能变成 fail-open），实际：\n${problems.join("\n")}`,
    );
  }
});

test("守卫自检 #416 R2 同作用域里的字面量同值 var 不毒化真实别名（must-be-green 夹具）", () => {
  for (const target of R371_TARGETS) {
    expectAccepted(
      target.probeSpec,
      target.probe({
        expression:
          `{(() => { var r = ${target.property}; var noise = 0; var noise = 0; ` +
          "return riskText(r); })()}",
      }),
      `${target.where}无关的字面量同值再声明`,
    );
  }
});

// ---------- #416 与 #406 的交叉：R1/R4 的新增双向探针 ----------

test("守卫自检 #416 R1 块级 function/class 声明在调用之后（hoist / TDZ）或 switch 分支内仍不得解析成外层别名", () => {
  for (const target of R371_TARGETS) {
    const redForms = [
      [
        "块内 function 声明在调用之后（hoist）",
        `{(() => { const r = ${target.property}; { return riskText(r); function r() { return 42; } } })()}`,
      ],
      [
        "块内 class 声明在调用之后（TDZ）",
        `{(() => { const r = ${target.property}; { return riskText(r); class r {} } })()}`,
      ],
      [
        "switch 的 CaseBlock 里 function 声明（跨 case 可见）",
        `{(() => { const r = ${target.property}; switch (flag) { case 1: function r() { return 42; } break; case 2: return riskText(r); } })()}`,
      ],
    ];
    for (const [form, expression] of redForms) {
      const label = `${target.where}${form}`;
      const problems = expectRejected(target.probeSpec, target.probe({ expression }), label);
      assert.ok(
        problems.some((problem) => problem.includes("实际解析为 r")),
        `${label}：块级绑定不得被当成外层别名，实参必须停在标识符「r」，实际：\n${problems.join("\n")}`,
      );
    }
    // 双向：声明在**兄弟块**里时不遮蔽块外的调用，仍必须解析回条目路径（不得一刀切放行）。
    expectAccepted(
      target.probeSpec,
      target.probe({
        expression:
          `{(() => { const r = ${target.property}; { function r() { return 42; } } ` +
          "return riskText(r); })()}",
      }),
      `${target.where}兄弟块内 function 声明不遮蔽块外调用`,
    );
  }
});

test("守卫自检 #416 R4 同名参数透传：参数索引 / 嵌套立即调用不得误红；纯遮蔽 / 非立即调用仍红", () => {
  for (const target of R371_TARGETS) {
    const base = target.property.split(".")[0];
    const greenForms = [
      [
        "第二个参数同名透传",
        `{(() => { const r = ${target.property}; return ((a: number, r: number) => riskText(r))(0, r); })()}`,
      ],
      [
        "嵌套立即调用逐层透传",
        `{(() => { const r = ${target.property}; return ((s: number) => ((r: number) => riskText(r))(s))(r); })()}`,
      ],
      [
        "实参先经另一条别名链",
        `{(() => { const r = ${target.property}; const q = r; return ((r: number) => riskText(r))(q); })()}`,
      ],
    ];
    for (const [form, expression] of greenForms) {
      expectAccepted(target.probeSpec, target.probe({ expression }), `${target.where}${form}`);
    }
    const pureShadow = expectRejected(
      target.probeSpec,
      target.probe({
        expression: `{(() => { return ((r: { risk: number }) => riskText(r.risk))(${base}); })()}`,
      }),
      `${target.where}纯遮蔽（形参是对象，实参是条目）`,
    );
    assert.ok(
      pureShadow.some((problem) => problem.includes("实际解析为 r.risk")),
      `${target.where}：纯遮蔽必须判红且实参停在 r.risk，实际：\n${pureShadow.join("\n")}`,
    );
    expectRejected(
      target.probeSpec,
      target.probe({
        expression:
          `{(() => { const r = ${target.property}; const f = (r: number) => riskText(r); ` +
          "return f(r); })()}",
      }),
      `${target.where}非立即调用（回调）`,
    );
    const reassigned = expectRejected(
      target.probeSpec,
      target.probe({
        expression:
          `{(() => { const r = ${target.property}; ` +
          "return ((r: number) => { r = 0; return riskText(r); })(r); })()}",
      }),
      `${target.where}同名参数被重新赋值`,
    );
    assert.ok(
      reassigned.some((problem) => problem.includes("再次赋值")),
      `${target.where}：参数被重新赋值时必须报「别名被再次赋值」，实际：\n${reassigned.join("\n")}`,
    );
  }
});
