import test from "node:test";
import assert from "node:assert/strict";
import ts from "typescript";
import {
  calleeOf,
  isRenderedJsxChild,
  isValuePreserving,
  outerWrapper,
  reachesBadgeWithoutAttribute,
  renderPositionOf,
  unwrapExpression,
} from "./render-position.mjs";

/**
 * `scripts/lib/render-position.mjs` 的直接单测（R430-L3）。
 *
 * 此前 `npm test` 的 glob 是 `scripts/*.test.mjs`，`scripts/lib/` 永远不会被单独执行：
 * helper 的覆盖完全依赖两个守卫恰好 import 了每个导出。这里逐个钉住导出的判定语义，
 * 并把「保值包装 / 外层丢弃 / 属性 / 嵌套元素」四类边界直接写成断言。
 */

function parseTsx(src) {
  return ts.createSourceFile(
    "probe.tsx",
    src,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TSX,
  );
}

function parseTs(src) {
  return ts.createSourceFile(
    "probe.ts",
    src,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
}

function walk(node, visit) {
  visit(node);
  ts.forEachChild(node, (child) => walk(child, visit));
}

function firstNode(sf, predicate) {
  let found = null;
  walk(sf, (node) => {
    if (!found && predicate(node)) found = node;
  });
  return found;
}

function badgeWith(sf, testId) {
  return firstNode(
    sf,
    (node) =>
      ts.isJsxElement(node) &&
      node.openingElement.attributes.properties.some(
        (prop) =>
          ts.isJsxAttribute(prop) &&
          prop.name.getText(sf) === "data-testid" &&
          prop.initializer &&
          ts.isStringLiteral(prop.initializer) &&
          prop.initializer.text === testId,
      ),
  );
}

function callsTo(sf, name) {
  const out = [];
  walk(sf, (node) => {
    if (
      ts.isCallExpression(node) &&
      ts.isIdentifier(node.expression) &&
      node.expression.text === name
    ) {
      out.push(node);
    }
  });
  return out;
}

test("unwrapExpression / outerWrapper：括号 / as / ! / <T> 都是保值包装，一路脱到原子表达式", () => {
  const tsx = parseTsx("const v = ((x) as string)!;");
  const initializer = firstNode(tsx, ts.isVariableDeclaration).initializer;
  assert.ok(ts.isNonNullExpression(initializer), "夹具须以 ! 收尾");
  const atom = unwrapExpression(initializer);
  assert.ok(ts.isIdentifier(atom));
  assert.equal(atom.text, "x");
  assert.equal(
    outerWrapper(atom),
    initializer,
    "outerWrapper 应回到最外层保值包装（NonNullExpression）",
  );

  // 类型断言 `<T>x` 只在 .ts 语法里成立（.tsx 下会被当成 JSX）。
  const plain = parseTs("const v = (((x)) as unknown as string);");
  const init2 = firstNode(plain, ts.isVariableDeclaration).initializer;
  assert.equal(unwrapExpression(init2).text, "x");
  assert.ok(ts.isParenthesizedExpression(init2));
});

test("calleeOf：立即调用的函数表达式先脱括号，再识别被调用者", () => {
  const sf = parseTsx("const v = (() => 1)();");
  const call = firstNode(sf, ts.isCallExpression);
  assert.ok(ts.isArrowFunction(calleeOf(call)), "(() => 1)() 的被调用者须是箭头函数");

  const sf2 = parseTsx("const v = f();");
  const plainCall = firstNode(sf2, ts.isCallExpression);
  assert.ok(ts.isIdentifier(calleeOf(plainCall)), "普通调用须原样返回标识符");
});

test("isValuePreserving：保值包装放行，参数位置 / 二元 / 逗号 / 静态文本模板拒绝", () => {
  const sf = parseTs(`
function f(x) {
  return (x);
}
const a = x && 1;
const b = g(x);
const c = x.toString();
const d = \`\${x}\`;
const e = \`v\${x}\`;
const h = (() => x)();
const i = (x, 1);
const j = () => x;
`);

  const returnStmt = firstNode(sf, ts.isReturnStatement);
  const returned = returnStmt.expression;
  const returnedAtom = returned.expression;
  assert.equal(returnedAtom.text, "x");
  assert.equal(isValuePreserving(returned, returnedAtom), true, "括号保值");
  assert.equal(isValuePreserving(returnStmt, returned), true, "return 保值");
  assert.equal(isValuePreserving(returnStmt.parent, returnStmt), true, "块保值");

  const andExpression = firstNode(
    sf,
    (node) =>
      ts.isBinaryExpression(node) &&
      node.operatorToken.kind === ts.SyntaxKind.AmpersandAmpersandToken,
  );
  assert.equal(isValuePreserving(andExpression, andExpression.left), false, "&& 外层丢弃");

  const call = firstNode(
    sf,
    (node) =>
      ts.isCallExpression(node) &&
      ts.isIdentifier(node.expression) &&
      node.expression.text === "g",
  );
  assert.equal(isValuePreserving(call, call.arguments[0]), false, "实参位置不算渲染");

  const toStringAccess = firstNode(
    sf,
    (node) =>
      ts.isPropertyAccessExpression(node) && node.name.text === "toString",
  );
  assert.equal(isValuePreserving(toStringAccess, toStringAccess.expression), true);
  assert.equal(
    isValuePreserving(toStringAccess.parent, toStringAccess),
    true,
    ".toString() 调用保值",
  );

  const templates = [];
  walk(sf, (node) => {
    if (ts.isTemplateExpression(node)) templates.push(node);
  });
  assert.equal(templates.length, 2);
  const [unique, withStatic] = templates;
  assert.equal(
    isValuePreserving(unique.templateSpans[0], unique.templateSpans[0].expression),
    true,
    "唯一插值模板保值",
  );
  assert.equal(
    isValuePreserving(
      withStatic.templateSpans[0],
      withStatic.templateSpans[0].expression,
    ),
    false,
    "带静态文本的模板不算直接渲染",
  );

  const immediateArrow = firstNode(
    sf,
    (node) => ts.isArrowFunction(node) && node.parameters.length === 0 && ts.isIdentifier(node.body),
  );
  assert.equal(isValuePreserving(immediateArrow, immediateArrow.body), true, "立即调用保值");

  const comma = firstNode(
    sf,
    (node) =>
      ts.isBinaryExpression(node) &&
      node.operatorToken.kind === ts.SyntaxKind.CommaToken,
  );
  assert.equal(isValuePreserving(comma, comma.left), false, "逗号表达式丢弃左侧值");

  const deferredArrow = firstNode(
    sf,
    (node) =>
      ts.isVariableDeclaration(node) &&
      node.name.getText(sf) === "j" &&
      ts.isArrowFunction(node.initializer),
  ).initializer;
  assert.equal(
    isValuePreserving(deferredArrow, deferredArrow.body),
    false,
    "未立即调用的函数体不是渲染位置",
  );
});

test("renderPositionOf / reachesBadgeWithoutAttribute：直接渲染放行，外层丢弃 / 属性 / 非徽标子树拒绝", () => {
  const sf = parseTsx(`
function P({ riskText, item }) {
  return (
    <>
      <span data-testid="b">
        {riskText(item.risk)}
        <b>{riskText(item.risk)}</b>
        {item.risk !== undefined && riskText(item.risk)}
        <i title={riskText(item.risk)} />
        {(riskText(item.risk), 1)}
        {void riskText(item.risk)}
      </span>
      <div data-testid="other">{riskText(item.risk)}</div>
    </>
  );
}
`);
  const badge = badgeWith(sf, "b");
  assert.ok(badge, "须找到 data-testid=b 的徽标");
  const calls = callsTo(sf, "riskText");
  assert.equal(calls.length, 7, `夹具里应有 7 处 riskText(...)，实际 ${calls.length}`);

  const direct = renderPositionOf(calls[0], badge);
  assert.ok(ts.isJsxExpression(direct), "直接渲染位置必须返回 JsxExpression");
  assert.equal(direct, calls[0].parent);
  assert.equal(
    reachesBadgeWithoutAttribute(calls[0].parent, badge),
    true,
    "容器到徽标全程保值时必须能走到徽标",
  );

  const nested = renderPositionOf(calls[1], badge);
  assert.ok(ts.isJsxExpression(nested), "嵌套元素里的直接渲染仍落在徽标子树内");
  const bold = calls[1].parent.parent;
  assert.ok(ts.isJsxElement(bold));
  assert.equal(isRenderedJsxChild(badge, bold), true, "<b> 是徽标的渲染子节点");

  assert.equal(
    renderPositionOf(calls[2], badge),
    null,
    "&& 外层丢弃的值不算渲染位置",
  );
  assert.equal(
    renderPositionOf(calls[3], badge),
    null,
    "属性值不是可见文本",
  );
  const attributeContainer = calls[3].parent;
  assert.equal(
    reachesBadgeWithoutAttribute(attributeContainer, badge),
    false,
    "经过 JsxAttribute 的容器不得被当成渲染位置",
  );
  assert.equal(
    isRenderedJsxChild(attributeContainer.parent, attributeContainer),
    false,
    "JsxAttribute 不是渲染子节点容器",
  );

  assert.equal(
    renderPositionOf(calls[4], badge),
    null,
    "逗号表达式丢弃调用结果",
  );
  assert.equal(
    renderPositionOf(calls[5], badge),
    null,
    "void 丢弃调用结果",
  );

  assert.equal(
    renderPositionOf(calls[6], badge),
    null,
    "别的徽标子树不是本徽标的渲染位置",
  );
  assert.equal(
    reachesBadgeWithoutAttribute(calls[6].parent, badge),
    false,
    "非徽标子树不得走到目标徽标",
  );
});
