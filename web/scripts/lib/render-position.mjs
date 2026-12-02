/**
 * 「渲染位置」判定 —— `risk-text.test.mjs` 与 `review-risk-display.test.mjs` **共用的唯一口径**。
 *
 * 为什么抽出来（R424-M2）：两个静态守卫各自实现了一遍「调用是否处在徽标的直接渲染位置」，
 * 而新守卫只脱括号、不脱保值包装 ⇒ `{riskText(item.risk).toString()}` /
 * `{riskText(item.risk) as string}` / `{riskText(item.risk)!}` 这类**等价写法**被新守卫误红、
 * 被既有守卫放行 —— 同一段代码两套守卫结论相反。这里只保留一份判定，两边同时 import，
 * 从结构上消除「两套实现会漂移」的可能。
 *
 * 判定语义（与 #377 R371-02 登记的完全一致）：
 *   从调用向上走，只允许**保值**的步骤：
 *     - 括号 / `as` / `<T>` 断言 / `!` / `satisfies`；
 *     - `return` 语句 / 块 / **立即调用**的函数表达式；
 *     - 字符串上的 `.toString()`、唯一插值且无静态文本的模板字符串；
 *   到达的 `JsxExpression` 必须**不在属性里**，且容器到徽标之间的每个 `JsxExpression`
 *   都必须**直接**包住被渲染的子树（外层丢弃的二元 / 逗号 / 三元表达式不算证据）。
 *
 * 属性值 / 二元表达式（`&&` / `||` / `??`）/ 逗号 / `void` / 实参位置一律**不算**渲染位置。
 */
import ts from "typescript";

/** 去掉不改变求值的包装：括号 / `as` / `<T>` 断言 / `!` / `satisfies`。 */
export function unwrapExpression(expression) {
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
export const VALUE_PRESERVING_KINDS = new Set([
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
export function outerWrapper(node) {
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
export function calleeOf(call) {
  return unwrapExpression(call.expression);
}

/**
 * `child` → `parent` 这一步是否**保值**（parent 的值就是 child 的值）。
 *
 * 允许：括号 / as / <T> / ! / satisfies、return 语句、块、**立即调用**的函数表达式
 * （`(() => { return riskText(x); })()`）、字符串上的 `.toString()`、唯一插值且无静态文本的
 * 模板字符串（`` `${riskText(x)}` ``）。
 * 不允许：逗号表达式、二元运算符（`&&` / `||` / `??`）、`void`、表达式语句、函数实参
 * ——这些位置里调用的**结果被丢掉**，徽标渲染的不是它。
 */
export function isValuePreserving(parent, child) {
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
    // 带静态文本 / 多插值的模板属未登记写法（保守判红，见各文件「已知边界」）。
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

/** JSX 子节点是否作为 parent（JsxElement / JsxFragment）的 children 被**渲染**。 */
export function isRenderedJsxChild(parent, child) {
  return (
    (ts.isJsxElement(parent) || ts.isJsxFragment(parent)) && parent.children.includes(child)
  );
}

/** 从 JSX 容器往上走到徽标元素；沿途必须一直留在求值路径上，且不能经过属性（属性值不可见）。 */
export function reachesBadgeWithoutAttribute(container, badge) {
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

/**
 * 判定一个调用是否处在**徽标的直接渲染位置**（#377 R371-02）。
 *
 * 从调用向上走，只允许**保值**的步骤；走到 `JsxExpression` 后再确认它**不在任何属性里**
 * 且确实落在徽标元素上。属性值 / 二元表达式 / 逗号表达式 / `void` / 实参位置一律返回 null。
 *
 * 注意：容器到徽标之间的每个 `JsxExpression` 都必须**直接**包住被渲染的子树。否则
 * `{cond && <b>{riskText(x)}</b>}` 这类「调用在嵌套元素里、外层把嵌套元素的值丢掉」的形态
 * 会被误当成证据（#385 F385-01）。
 *
 * @param {ts.Node} call 调用节点
 * @param {ts.JsxElement} badge 徽标元素（搜索的子树根）
 * @returns {ts.JsxExpression | null}
 */
export function renderPositionOf(call, badge) {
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
