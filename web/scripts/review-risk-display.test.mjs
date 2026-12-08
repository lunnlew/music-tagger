import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import ts from "typescript";
import { reasonLabel } from "../src/features/review/reasonLabel.ts";
import {
  outerWrapper,
  renderPositionOf,
} from "./lib/render-position.mjs";

/**
 * #11 AC3 窄切片：复核队列的 risk 数值 / 跳过原因在 UI 上可见、可断言。
 *
 * 口径与边界（先说清楚，别把静态守卫当运行证明）：
 *   - 本文件是 **静态源码守卫**，不是浏览器渲染证明，也不是 e2e。它只证明源码里
 *     存在带稳定 data-testid 的 JSX 元素、调用处在「正向 JSX 条件 + 直接渲染位置」、
 *     且键盘分支连到正确的动作。
 *   - 结论（#11 AC3）：**源码挂点已钉；队列条/复核页的运行时可见性尚未由任何 e2e
 *     断言证明**（web/e2e 当前 0 处引用 rv-risk-value / rv-skip-reason /
 *     queue-risk-value / review-queue-skip-reason），属后续切片。
 *   - riskText 的实参路径 / 别名 / 本地遮蔽语义由既有 risk-text.test.mjs 负责；
 *     本文件**不复刻**那套口径（避免 `item?.risk`、`item["risk"]` 等写法两边判定
 *     冲突），只钉挂点、外层正向守卫与直接渲染位置，两层合起来才构成完整证据。
 *   - **「直接渲染位置」的判定与 risk-text.test.mjs 共用一份实现**
 *     （`scripts/lib/render-position.mjs`，R424-M2）。此前两边各写一套：本文件只脱括号，
 *     既有守卫会沿保值包装（括号 / `as` / `!` / satisfies / `.toString()` / 唯一插值模板）上溯
 *     ⇒ `{riskText(item.risk).toString()}` 这类等价改写被本文件误红、被既有守卫放行。
 *     现在两边 import 同一个 `renderPositionOf()`，同绿同红。
 *   - **外层正向守卫**也必须被钉住（R424-M1）：`{item.risk !== undefined && (` /
 *     `{cur.risk !== undefined && (` 被改成 `false &&` 或整条删掉时，徽标**永不渲染**，
 *     AC3「risk 数值可见」直接失效。此前两套静态守卫对此全绿 = 没有回归钉。
 *   - **键盘方向按表达式相等判定**（R424-L1）：旧实现用 `norm(...).includes("i+1")`，
 *     `setIdx((i) => i + 10)` 的文本 `"i+10"` 含 `"i+1"` ⇒ 步进被改成跳 10 条也不报警。
 *     现在取返回值表达式（含 `Math.min` / `Math.max` 等夹取包装的内层）与 `i + 1` / `i - 1`
 *     做归一化文本**相等**比较。
 *   - **诱饵局部常量不算方向证据**（R430-L1）：块体里只有 `return` 的裸标识符实参**确由**
 *     同一块的 `const` / `let` 绑定时才取该绑定的初始化式；其余 `const` / `let` 一律忽略。
 *     `setIdx((i) => { const next = i + 1; return i + 10; })` 必红，
 *     `const next = i + 1; return next` 仍绿。
 *   - **块内后续赋值覆盖初始化式**（R438-L1）：`let next = i + 1; next = i + 10; return next;`
 *     的最后生效步进是 `i + 10` 而非 `i + 1`；bindings 按源码顺序记录简单 `x = <expr>`，
 *     解析 `return` 时取最后一次赋值 ⇒ 必红。`next = Math.min(next, max)` 这类夹取重写
 *     不做完整数据流解析（#434 close note 的 out-of-scope 边界）。
 *   - **真实源码的变异自检从 AST 取步进表达式**（R430-L2）：不再硬编码 `Math.min(i + 1, …)`
 *     整段文本（合法重构会误红并掩盖方向 fail-open）；找不到时 `t.skip()` 并说明原因。
 *   - reasonLabel() 是纯函数，Node 24 的类型剥离让 .ts 可直接 import；
 *     「未知原因码兜底」用真正的运行时断言，而不是读源码文本。
 *   - 每条守卫都有自检夹具：删挂点 / 换常量 / 绕过 reasonLabel / 删守卫条件 /
 *     条件表达式包住调用 / 删**外层正向条件** / 步进改成非 ±1 / 删键盘分支 /
 *     键位动作对调都会让对应用例变红。
 *
 * 键盘流说明：issue 里提到的 J/K/A/R/S 在 ReviewPage 中**未实现**，这是已登记的
 * 产品缺口（#216 / T42，见 web/e2e/inventory/operation-lines.mjs:97 与
 * docs/06-automation.md:128）。这里钉住当前真实存在的键盘流：队列条
 * ↓/j、↑/k、⏎、I/i 四个分支各自的动作（setIdx 前进/后退、accept、ignore，
 * 且都 preventDefault）+ 复核行 Enter 打开抽屉。
 */

const REVIEW_FILE = "web/src/features/review/ReviewPage.tsx";
const QUEUE_FILE = "web/src/features/library/QueueBar.tsx";
const reviewSrc = readFileSync(
  new URL("../src/features/review/ReviewPage.tsx", import.meta.url),
  "utf8",
);
const queueSrc = readFileSync(
  new URL("../src/features/library/QueueBar.tsx", import.meta.url),
  "utf8",
);

/* ---------- 通用 AST 工具 ---------- */

function parseTsx(file, src) {
  return ts.createSourceFile(
    file,
    src,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TSX,
  );
}

function walk(node, visit) {
  visit(node);
  ts.forEachChild(node, (child) => walk(child, visit));
}

const norm = (node, sf) => node.getText(sf).replace(/\s+/g, "");

/** 读 JSX 字符串属性：字面量/`{"字面量"}` 返回 text，缺失返回 undefined，动态返回 null。 */
function jsxStringAttribute(element, name, sf) {
  for (const prop of element.openingElement.attributes.properties) {
    if (!ts.isJsxAttribute(prop)) continue;
    if (prop.name.getText(sf) !== name) continue;
    const init = prop.initializer;
    if (!init) return "";
    if (ts.isStringLiteral(init)) return init.text;
    if (
      ts.isJsxExpression(init) &&
      init.expression &&
      ts.isStringLiteral(init.expression)
    ) {
      return init.expression.text;
    }
    return null;
  }
  return undefined;
}

function elementsWithTestId(sf, testId) {
  const out = [];
  walk(sf, (node) => {
    if (
      ts.isJsxElement(node) &&
      jsxStringAttribute(node, "data-testid", sf) === testId
    ) {
      out.push(node);
    }
  });
  return out;
}
/**
 * 直接渲染位置判定 —— 与 `risk-text.test.mjs` **共用同一实现**（R424-M2）。
 *
 * 此前这里自带一套只脱括号的实现，而既有守卫会沿保值包装（括号 / `as` / `<T>` / `!` /
 * satisfies / `.toString()` / 唯一插值模板）上溯 ⇒ `{riskText(item.risk).toString()}`、
 * `{riskText(item.risk) as string}`、`{riskText(item.risk)!}` 三种等价写法被本文件误红、
 * 被既有守卫放行。现在两边都调 `renderPositionOf()`：同绿同红，判定语义只维护一份。
 */

/** 元素「渲染子树」里处于直接渲染位置的具名调用。 */
function directlyRenderedCalls(element, sf, calleeName) {
  const out = [];
  const visit = (node) => {
    if (ts.isJsxAttribute(node)) return;
    if (
      ts.isCallExpression(node) &&
      ts.isIdentifier(node.expression) &&
      node.expression.text === calleeName &&
      renderPositionOf(node, element) !== null
    ) {
      out.push(node);
    }
    ts.forEachChild(node, visit);
  };
  for (const child of element.children) visit(child);
  return out;
}

function hasRiskLabel(element, sf) {
  return directlyRenderedCalls(element, sf, "t").some(
    (call) =>
      call.arguments.length > 0 &&
      ts.isStringLiteral(call.arguments[0]) &&
      call.arguments[0].text === "风险",
  );
}

/** span 是否直接挂在 `expectedLeft && (<span …>…)` 的右侧。 */
function guardedBy(span, sf, expectedLeft) {
  const node = outerWrapper(span);
  const parent = node.parent;
  return (
    Boolean(parent) &&
    ts.isBinaryExpression(parent) &&
    parent.operatorToken.kind === ts.SyntaxKind.AmpersandAmpersandToken &&
    parent.right === node &&
    norm(parent.left, sf) === expectedLeft.replace(/\s+/g, "")
  );
}

/* ---------- 守卫主体：返回问题列表（空数组 = 通过） ---------- */

/** 风险数值徽标：恰好一个挂点，且子树里有直接渲染的 riskText(...)。 */
function riskValueProblems(sf, testId, where, expectedLeft) {
  const problems = [];
  const badges = elementsWithTestId(sf, testId);
  if (badges.length !== 1) {
    problems.push(
      `${where}: 须恰好有 1 个 data-testid="${testId}" 的 JSX 元素（当前 ${badges.length} 个）` +
        "——挂点被删/改名即视为 AC3 回归",
    );
    return problems;
  }
  const badge = badges[0];
  const calls = directlyRenderedCalls(badge, sf, "riskText");
  if (calls.length !== 1) {
    problems.push(
      `${where}: data-testid="${testId}" 的子树里须恰好有 1 个处于直接渲染位置的 riskText(...)` +
        `（当前 ${calls.length} 个；条件/逗号/void/属性里的调用不算可见文本）`,
    );
  } else if (calls[0].arguments.length !== 1) {
    problems.push(
      `${where}: riskText(...) 必须只接收 1 个实参（徽标只显示一个风险值），实际 ${calls[0].arguments.length} 个`,
    );
  }
  // 外层正向条件：徽标必须由「条目自己的 risk 存在」守卫（R424-M1）。
  // 没有这一条时，把 `item.risk !== undefined &&` / `cur.risk !== undefined &&` 改成
  // `false &&` 会让徽标永不渲染，而两套静态守卫都是绿的 —— 「风险徽标永不渲染」无回归钉。
  if (!guardedBy(badge, sf, expectedLeft)) {
    problems.push(
      `${where}: data-testid="${testId}" 必须由 ${expectedLeft} && 守卫——` +
        "条件被去掉/改成 false 时徽标永不渲染，风险数值就看不见了",
    );
  }
  // 实参路径/别名语义交给 risk-text.test.mjs，本文件不复制口径。
  if (!hasRiskLabel(badge, sf)) {
    problems.push(
      `${where}: data-testid="${testId}" 的渲染子树里缺少直接渲染的 t("风险") 文案——数值失去可见含义`,
    );
  }
  return problems;
}

/** 跳过/推荐原因：挂点 + 直接渲染的 reasonLabel(item.reason, t) + 缺失原因不渲染。 */
function reasonProblems(sf, where) {
  const problems = [];
  const spans = elementsWithTestId(sf, "rv-skip-reason");
  if (spans.length !== 1) {
    problems.push(
      `${where}: 须恰好有 1 个 data-testid="rv-skip-reason" 的 JSX 元素（当前 ${spans.length} 个）` +
        "——挂点被删/改名即视为 AC3 回归",
    );
    return problems;
  }
  const span = spans[0];
  const calls = directlyRenderedCalls(span, sf, "reasonLabel");
  if (calls.length !== 1) {
    problems.push(
      `${where}: data-testid="rv-skip-reason" 的子树里须恰好有 1 个处于直接渲染位置的 reasonLabel(...)` +
        `（当前 ${calls.length} 个；条件/逗号/void 里的调用不算可见文本）`,
    );
  } else {
    const call = calls[0];
    if (call.arguments.length !== 2) {
      problems.push(
        `${where}: reasonLabel(reason, t) 须接收 2 个实参，实际 ${call.arguments.length} 个`,
      );
    } else {
      if (norm(call.arguments[0], sf) !== "item.reason") {
        problems.push(
          `${where}: reasonLabel(...) 第一个实参须解析回 item.reason，实际 ${call.arguments[0].getText(sf)}`,
        );
      }
      if (norm(call.arguments[1], sf) !== "t") {
        problems.push(
          `${where}: reasonLabel(...) 第二个实参须是 t（翻译入口），实际 ${call.arguments[1].getText(sf)}`,
        );
      }
    }
  }
  if (!guardedBy(span, sf, "item.reason")) {
    problems.push(
      `${where}: data-testid="rv-skip-reason" 必须由 item.reason && 守卫——缺失原因时不得渲染空徽标`,
    );
  }
  return problems;
}

/** 队列条跳过原因：挂点 + 直接渲染的 reasonLabel(cur.reason, t) + cur.reason && 守卫（#727 R3）。 */
function queueReasonProblems(sf, where) {
  const problems = [];
  const spans = elementsWithTestId(sf, "review-queue-skip-reason");
  if (spans.length !== 1) {
    problems.push(
      `${where}: 须恰好有 1 个 data-testid="review-queue-skip-reason" 的 JSX 元素（当前 ${spans.length} 个）`,
    );
    return problems;
  }
  const span = spans[0];
  const calls = directlyRenderedCalls(span, sf, "reasonLabel");
  if (calls.length !== 1) {
    problems.push(
      `${where}: data-testid="review-queue-skip-reason" 的子树里须恰好有 1 个处于直接渲染位置的 reasonLabel(...)` +
        `（当前 ${calls.length} 个；原样铺 cur.reason 会把 policy:field_low_confidence:0.62<0.90 这类内部码给用户看，#727 R3）`,
    );
  } else {
    const call = calls[0];
    if (call.arguments.length !== 2) {
      problems.push(
        `${where}: reasonLabel(reason, t) 须接收 2 个实参，实际 ${call.arguments.length} 个`,
      );
    } else {
      if (norm(call.arguments[0], sf) !== "cur.reason") {
        problems.push(
          `${where}: reasonLabel(...) 第一个实参须解析回 cur.reason，实际 ${call.arguments[0].getText(sf)}`,
        );
      }
      if (norm(call.arguments[1], sf) !== "t") {
        problems.push(
          `${where}: reasonLabel(...) 第二个实参须是 t（翻译入口），实际 ${call.arguments[1].getText(sf)}`,
        );
      }
    }
  }
  if (!guardedBy(span, sf, "cur.reason")) {
    problems.push(
      `${where}: data-testid="review-queue-skip-reason" 必须由 cur.reason && 守卫——缺失原因时不得渲染空徽标`,
    );
  }
  return problems;
}

/* ---------- 键盘流守卫：字面量 + 动作 ---------- */

const QUEUE_KEYS = new Set(["ArrowDown", "j", "ArrowUp", "k", "Enter", "i", "I"]);

const KEY_ACTION_GROUPS = [
  {
    keys: ["ArrowDown", "j"],
    action: "setIdx",
    direction: "i+1",
    label: "↓/j 下一条",
  },
  {
    keys: ["ArrowUp", "k"],
    action: "setIdx",
    direction: "i-1",
    label: "↑/k 上一条",
  },
  { keys: ["Enter"], action: "accept", direction: null, label: "⏎ 接受" },
  { keys: ["i", "I"], action: "ignore", direction: null, label: "I 忽略" },
];

function isKeyAccess(node) {
  return ts.isPropertyAccessExpression(node) && node.name.text === "key";
}

/** 收集 `X.key === "字面量"` 里的字面量（覆盖 === / ==，双向书写）。 */
function keyComparisons(root) {
  const keys = new Set();
  walk(root, (node) => {
    if (!ts.isBinaryExpression(node)) return;
    const kind = node.operatorToken.kind;
    if (
      kind !== ts.SyntaxKind.EqualsEqualsEqualsToken &&
      kind !== ts.SyntaxKind.EqualsEqualsToken
    ) {
      return;
    }
    if (isKeyAccess(node.left) && ts.isStringLiteral(node.right)) {
      keys.add(node.right.text);
    } else if (isKeyAccess(node.right) && ts.isStringLiteral(node.left)) {
      keys.add(node.left.text);
    }
  });
  return keys;
}

/**
 * `setIdx((i) => <expr>)` 实参里**真正决定步进**的表达式，归一化成无空白文本（R424-L1）。
 *
 * 方向判定必须是**表达式相等**，不能是文本子串：`norm(...).includes("i+1")` 会让
 * `setIdx((i) => i + 10)` 通过（"i+10" 含 "i+1"），键盘步进被改成跳 10 条时守卫不响。
 *
 * @returns {string[]} 归一化后的候选表达式文本（无空白）
 */
function directionExpressionsOf(node, sf) {
  return directionNodesOf(node, sf).map((expression) => norm(expression, sf));
}

/**
 * 把回调块内一条语句中的简单赋值 `x = <expr>` 记进 bindings（R438-L1）。
 *
 * 只认左值是裸标识符、且该标识符已由同一块的 const/let 声明绑定的 `=`；
 * 先递归子节点再记录本节点，使嵌套赋值按顺序生效、外层赋值最后覆盖。
 * 箭头 / 函数 / 方法 / constructor / accessor 等函数内部是另一个作用域，整棵跳过。
 * 复合赋值（`+=` 等）、解构赋值与 `Math.min(x, …)` 夹取求值不在范围内（#434 边界）。
 */
function applyAssignments(statement, bindings) {
  const visit = (node) => {
    if (ts.isFunctionLike(node) || ts.isClassLike(node)) return;
    ts.forEachChild(node, visit);
    if (
      ts.isBinaryExpression(node) &&
      node.operatorToken.kind === ts.SyntaxKind.EqualsToken &&
      ts.isIdentifier(node.left) &&
      bindings.has(node.left.text)
    ) {
      bindings.set(node.left.text, node.right);
    }
  };
  visit(statement);
}

/**
 * `setIdx(...)` 实参里决定步进的**表达式节点**（R424-L1 / R430-L1 / R438-L1）。
 *
 * 取表达式的方式：实参是箭头函数 / 函数表达式时，取其**返回值表达式**（简洁体直接取体，
 * 块体取第一个 `return` 的实参）；否则取实参本身。返回值外层再套 `Math.min` / `Math.max` /
 * `Math.trunc` 等**夹取包装**时，继续向下取第一层实参——步进方向由内层 `i ± 1` 决定。
 * 结果做**集合成员判断**（相等），`i + 10` / `i * 2` 之类一律不匹配。
 *
 * 块体里的 `const` / `let` **不是**方向证据（R430-L1）：只有当 `return` 的实参是**裸标识符**
 * 且该标识符确由同一块内的 `const` / `let` 绑定时，才取那条绑定的初始化式；否则只收 `return`
 * 的实参。此前把回调体里任意 `const` / `let` 初始化式都塞进候选集合，导致
 * `setIdx((i) => { const next = i + 1; return i + 10; })` 的诱饵常量 `i+1` 让真正的 `i+10`
 * 通过方向检查（评审 R430-L1）。现在该形态只收 `i+10` ⇒ 必红；合法的
 * `const next = i + 1; return next` 仍取 `i+1` ⇒ 仍绿。
 *
 * 绑定的**最后生效值**才是方向证据（R438-L1）：`let next = i + 1; next = i + 10; return next`
 * 必须解析到 `i+10`；只认块内简单 `x = <expr>` 赋值，按语句顺序覆盖 bindings。
 * 不解析嵌套函数体里的赋值（另一个作用域），也不试图求值 `Math.min(next, …)` 这类
 * 夹取重写（#434 close note 的明确边界）。
 */
function directionNodesOf(node, sf) {
  const out = [];
  const collect = (expression) => {
    if (!expression) return;
    if (ts.isArrowFunction(expression) || ts.isFunctionExpression(expression)) {
      const body = expression.body;
      if (!ts.isBlock(body)) {
        collect(body);
        return;
      }
      const bindings = new Map();
      for (const statement of body.statements) {
        if (ts.isVariableStatement(statement)) {
          // 只认块作用域声明（const / let）；`var` 的再声明语义不同，不作为方向证据。
          const blockScoped =
            (statement.declarationList.flags &
              (ts.NodeFlags.Const | ts.NodeFlags.Let)) !==
            0;
          if (!blockScoped) continue;
          for (const declaration of statement.declarationList.declarations) {
            if (
              ts.isIdentifier(declaration.name) &&
              declaration.initializer
            ) {
              bindings.set(declaration.name.text, declaration.initializer);
            }
          }
          continue;
        }
        // R438-L1：按源码顺序把块内简单 `x = <expr>` 记入 bindings，最后一次赋值覆盖
        // 初始化式与前一次赋值。只改 bindings，不直接塞进候选集合——诱饵赋值仍不影响
        // `return` 的裸标识符解析（R430-L1）。
        applyAssignments(statement, bindings);
        if (!ts.isReturnStatement(statement) || !statement.expression) continue;
        const returned = statement.expression;
        if (ts.isIdentifier(returned) && bindings.has(returned.text)) {
          // `const next = i + 1; return next;` —— 步进由绑定初始化式决定。
          collect(resolveBinding(returned, bindings));
        } else {
          // 回调体里与 return 无关的 const/let 不得进入候选集合（R430-L1）。
          collect(returned);
        }
        return;
      }
      return;
    }
    out.push(expression);
    // 夹取/取整包装：`Math.min(i + 1, …)` / `Math.max(0, i - 1)` / `Math.trunc(x)`
    if (
      ts.isCallExpression(expression) &&
      ts.isPropertyAccessExpression(expression.expression) &&
      ts.isIdentifier(expression.expression.expression) &&
      expression.expression.expression.text === "Math" &&
      ["min", "max", "trunc", "round", "floor", "ceil"].includes(
        expression.expression.name.text,
      )
    ) {
      for (const argument of expression.arguments) collect(argument);
    }
  };
  collect(node);
  return out.filter(Boolean);
}

/** 沿 `const a = b; const b = <expr>` 或块内 `a = <expr>`（取最后生效值）解析到真正的表达式（防环）。 */
function resolveBinding(identifier, bindings, seen = new Set()) {
  if (seen.has(identifier.text)) return identifier;
  seen.add(identifier.text);
  const initializer = bindings.get(identifier.text);
  if (!initializer) return identifier;
  if (ts.isIdentifier(initializer)) {
    return resolveBinding(initializer, bindings, seen);
  }
  return initializer;
}

/**
 * 从**真实源码** AST 取 ↓/j 分支 `setIdx(...)` 回调的步进表达式节点（R430-L2）。
 *
 * 不再硬编码 `Math.min(i + 1, …)` 整段文本：真实源码合法重构成
 * `const next = i + 1; return next` 后仍能定位到初始化式里的 `i + 1`；
 * 诱饵形态（`const next = i + 1; return i + 10`）取 `return` 的实参 `i + 10`
 * ——变异照样生效，方向检查给出真红，而不是「变异未生效」的误红。
 * 无法定位（找不到 onKey / ↓ 分支 / setIdx 回调）时返回 null，调用方 `t.skip()`。
 */
function realDownStepNode(source) {
  const sf = parseTsx(QUEUE_FILE, source);
  const handler = findOnKeyHandler(sf);
  if (!handler) return null;
  const branch = keyboardBranches(handler.body).find((candidate) =>
    candidate.keys.has("ArrowDown"),
  );
  if (!branch) return null;
  const call = callsNamed(branch.node.thenStatement, "setIdx")[0];
  if (!call || call.arguments.length === 0) return null;
  let fn = call.arguments[0];
  while (ts.isParenthesizedExpression(fn)) fn = fn.expression;
  if (!ts.isArrowFunction(fn) && !ts.isFunctionExpression(fn)) return null;
  const valueNodes = directionNodesOf(fn, sf);
  if (valueNodes.length === 0) return null;
  const parameter = fn.parameters[0];
  const parameterName =
    parameter && ts.isIdentifier(parameter.name) ? parameter.name.text : null;
  let step = null;
  walk(valueNodes[0], (node) => {
    if (step || !parameterName || !ts.isBinaryExpression(node)) return;
    const kind = node.operatorToken.kind;
    if (
      kind !== ts.SyntaxKind.PlusToken &&
      kind !== ts.SyntaxKind.MinusToken
    ) {
      return;
    }
    if (
      ts.isIdentifier(node.left) &&
      node.left.text === parameterName &&
      ts.isNumericLiteral(node.right) &&
      node.right.text === "1"
    ) {
      step = node;
    }
  });
  // 找不到 `i ± 1` 时退回真正的值表达式本身（诱饵 / 非 ±1 实现仍能施加变异）。
  return { sf, node: step ?? valueNodes[0] };
}

function callsNamed(root, name) {
  const out = [];
  walk(root, (node) => {
    if (!ts.isCallExpression(node)) return;
    const callee = node.expression;
    const calleeName = ts.isIdentifier(callee)
      ? callee.text
      : ts.isPropertyAccessExpression(callee)
        ? callee.name.text
        : null;
    if (calleeName === name) out.push(node);
  });
  return out;
}

function findOnKeyHandler(sf) {
  let handler = null;
  walk(sf, (node) => {
    if (
      ts.isVariableDeclaration(node) &&
      ts.isIdentifier(node.name) &&
      node.name.text === "onKey" &&
      node.initializer
    ) {
      let init = node.initializer;
      while (ts.isParenthesizedExpression(init)) init = init.expression;
      if (ts.isArrowFunction(init) || ts.isFunctionExpression(init)) {
        handler = init;
      }
    }
  });
  return handler;
}

/** 含任一队列键字面量的 if 分支（else-if 也算）。 */
function keyboardBranches(root) {
  const branches = [];
  walk(root, (node) => {
    if (!ts.isIfStatement(node)) return;
    const keys = keyComparisons(node.expression);
    if ([...keys].some((key) => QUEUE_KEYS.has(key))) {
      branches.push({ keys, node });
    }
  });
  return branches;
}

function hasKeydownListener(sf, methodName) {
  let found = false;
  walk(sf, (node) => {
    if (!ts.isCallExpression(node)) return;
    const callee = node.expression;
    if (
      !ts.isPropertyAccessExpression(callee) ||
      callee.name.text !== methodName
    ) {
      return;
    }
    const [first, second] = node.arguments;
    if (
      first &&
      ts.isStringLiteral(first) &&
      first.text === "keydown" &&
      second &&
      ts.isIdentifier(second) &&
      second.text === "onKey"
    ) {
      found = true;
    }
  });
  return found;
}

const QUEUE_HINT = "↑↓ 切换 · ⏎ 接受并前进 · I 忽略";

function queueKeyboardProblems(sf, src, where) {
  const problems = [];
  const handler = findOnKeyHandler(sf);
  if (!handler) {
    problems.push(`${where}: 找不到 const onKey = (e) => … 键盘处理器`);
  } else {
    const branches = keyboardBranches(handler.body);
    for (const group of KEY_ACTION_GROUPS) {
      for (const key of group.keys) {
        const branch = branches.find((candidate) =>
          candidate.keys.has(key),
        );
        if (!branch) {
          problems.push(
            `${where}: 键盘流缺少 e.key === "${key}" 分支（${group.label}）`,
          );
          continue;
        }
        const branchBody = branch.node.thenStatement;
        if (callsNamed(branchBody, "preventDefault").length === 0) {
          problems.push(
            `${where}: e.key === "${key}" 分支缺少 preventDefault()`,
          );
        }
        const actions = callsNamed(branchBody, group.action);
        if (actions.length === 0) {
          problems.push(
            `${where}: e.key === "${key}" 分支缺少 ${group.action}(...) 动作` +
              `（${group.label} 的键位语义被改/动作被换）`,
          );
        } else if (group.direction) {
          // 方向判定是**表达式相等**（R424-L1），不是文本子串：`includes("i+1")` 会让
          // `setIdx((i) => i + 10)` 通过（"i+10" 里含 "i+1"），步进被改成跳 10 条也不报警。
          const rightDirection = actions.some(
            (call) =>
              call.arguments.length > 0 &&
              directionExpressionsOf(call.arguments[0], sf).includes(group.direction),
          );
          if (!rightDirection) {
            problems.push(
              `${where}: e.key === "${key}" 分支的 ${group.action}(...) 方向不是 ${group.direction}` +
                "（前进/后退被对调，或被改成非 ±1 的步进）",
            );
          }
        }
      }
    }
  }
  if (!hasKeydownListener(sf, "addEventListener")) {
    problems.push(
      `${where}: 缺少 window.addEventListener("keydown", onKey)——键盘流入口被移除`,
    );
  }
  if (!hasKeydownListener(sf, "removeEventListener")) {
    problems.push(
      `${where}: 缺少 removeEventListener("keydown", onKey)——键盘流卸载路径被移除`,
    );
  }
  if (!src.includes(QUEUE_HINT)) {
    problems.push(`${where}: 队列条快捷键提示「${QUEUE_HINT}」被删/改写`);
  }
  return problems;
}

/** 复核行：onKeyDown 处理器里保留 Enter 比较与 onOpen() 调用。 */
function rowEnterProblems(sf, where) {
  const handlers = [];
  walk(sf, (node) => {
    if (ts.isJsxAttribute(node) && node.name.getText(sf) === "onKeyDown") {
      handlers.push(node);
    }
  });
  if (handlers.length !== 1) {
    return [
      `${where}: 须恰好保留 1 个行内 onKeyDown 处理器（当前 ${handlers.length} 个）`,
    ];
  }
  const init = handlers[0].initializer;
  if (!init || !ts.isJsxExpression(init) || !init.expression) {
    return [`${where}: onKeyDown 的值须是事件处理函数`];
  }
  const fn = init.expression;
  if (!ts.isArrowFunction(fn) && !ts.isFunctionExpression(fn)) {
    return [`${where}: onKeyDown 须直接是箭头函数/函数表达式`];
  }
  const problems = [];
  if (!keyComparisons(fn.body).has("Enter")) {
    problems.push(`${where}: 复核行 onKeyDown 不再比较 Enter——行键盘打开被打断`);
  }
  if (callsNamed(fn.body, "onOpen").length === 0) {
    problems.push(`${where}: 复核行 onKeyDown 不再调用 onOpen()——Enter 打开抽屉被移除`);
  }
  return problems;
}

function reviewProblems(sf, where) {
  return [
    ...riskValueProblems(sf, "rv-risk-value", where, "item.risk !== undefined"),
    ...reasonProblems(sf, where),
  ];
}

/* ---------- 真实文件断言 ---------- */

test("复核页 risk 数值：挂点 rv-risk-value + 直接渲染的 riskText(...) + 风险文案", () => {
  const problems = riskValueProblems(
    parseTsx(REVIEW_FILE, reviewSrc),
    "rv-risk-value",
    REVIEW_FILE,
    "item.risk !== undefined",
  );
  assert.deepEqual(problems, [], problems.join("\n"));
});

test("复核页跳过/推荐原因：挂点 rv-skip-reason + 直接渲染的 reasonLabel(item.reason, t) + 缺失守卫", () => {
  const problems = reasonProblems(parseTsx(REVIEW_FILE, reviewSrc), REVIEW_FILE);
  assert.deepEqual(problems, [], problems.join("\n"));
});

test("队列条 risk 数值：挂点 queue-risk-value + 直接渲染的 riskText(...) + 风险文案", () => {
  const problems = riskValueProblems(
    parseTsx(QUEUE_FILE, queueSrc),
    "queue-risk-value",
    QUEUE_FILE,
    "cur.risk !== undefined",
  );
  assert.deepEqual(problems, [], problems.join("\n"));
});

test("队列条跳过原因：挂点 review-queue-skip-reason + 直接渲染 reasonLabel(cur.reason, t) + 缺失守卫", () => {
  const problems = queueReasonProblems(
    parseTsx(QUEUE_FILE, queueSrc),
    QUEUE_FILE,
  );
  assert.deepEqual(problems, [], problems.join("\n"));
});

test("现有键盘流不回归：队列条 ↓/j、↑/k、⏎、I/i 的动作与 preventDefault + 复核行 Enter 打开（J/K/A/R/S 未实现，见 #216/T42）", () => {
  const problems = [
    ...queueKeyboardProblems(
      parseTsx(QUEUE_FILE, queueSrc),
      queueSrc,
      QUEUE_FILE,
    ),
    ...rowEnterProblems(parseTsx(REVIEW_FILE, reviewSrc), REVIEW_FILE),
  ];
  assert.deepEqual(problems, [], problems.join("\n"));
});

/* ---------- 可执行函数断言：未知原因码兜底 ---------- */

test("未知原因码兜底：原样展示，不出现 undefined/null/空串", () => {
  const identity = (key) => key;
  const unknown = [
    "policy:future_gate_v2",
    "policy:unknown_level",
    "locked:field",
    "gate:l9",
    "文本召回",
  ];
  for (const code of unknown) {
    const out = reasonLabel(code, identity);
    assert.equal(typeof out, "string", `${code} 必须渲染成字符串`);
    assert.equal(out, code, `${code} 未知码按既有口径原样透传`);
    assert.notEqual(out, "", `${code} 不得渲染为空串`);
    assert.ok(
      !/\bundefined\b|\bnull\b/.test(out),
      `${code} 不得渲染成 undefined/null`,
    );
  }
});

/* ---------- 回归钉：渲染位置口径与既有 risk-text 守卫一致（R424-M2） ---------- */

// `.toString()` / `as string` / `!` / 括号 / 唯一插值模板都是**保值**包装：徽标渲染的仍是
// riskText(...) 的文本。既有 `risk-text.test.mjs` 一直放行这几种写法；本文件此前只脱括号 ⇒
// 同样一段合法等价改写，新守卫红、既有守卫绿。现在两边共用 `renderPositionOf()`，必须同绿。
test("守卫自检 R424-M2：保值包装（.toString / as / ! / 括号 / 插值模板）不得误红，外层丢弃仍必须红", () => {
  const reviewForms = [
    ["多一层括号", "{(riskText(item.risk))}"],
    ["多层括号", "{(((riskText(item.risk))))}"],
    [".toString()", "{riskText(item.risk).toString()}"],
    ["as string", "{riskText(item.risk) as string}"],
    ["非空断言 !", "{riskText(item.risk)!"],
    ["satisfies", "{riskText(item.risk) satisfies number}"],
    ["唯一插值模板", "{`${riskText(item.risk)}`}"],
    ["立即调用包裹", "{((): string => riskText(item.risk))()}"],
  ];
  for (const [form, expression] of reviewForms) {
    const src = REVIEW_PROBE.replace("{riskText(item.risk)}", expression);
    assert.notEqual(src, REVIEW_PROBE, `夹具变异「${form}」未生效`);
    assert.deepEqual(
      reviewProblems(parseProbe(src), "review-probe"),
      [],
      `保值包装「${form}」与既有 risk-text 守卫同口径，不得误红`,
    );
  }
  const queueForms = [
    [".toString()", "{riskText(cur.risk).toString()}"],
    ["as string", "{riskText(cur.risk) as string}"],
    ["非空断言 !", "{riskText(cur.risk)!"],
  ];
  for (const [form, expression] of queueForms) {
    const src = QUEUE_PROBE.replace("{riskText(cur.risk)}", expression);
    assert.notEqual(src, QUEUE_PROBE, `队列条夹具变异「${form}」未生效`);
    assert.deepEqual(
      riskValueProblems(
        parseProbe(src),
        "queue-risk-value",
        "queue-probe",
        "cur.risk !== undefined",
      ),
      [],
      `队列条保值包装「${form}」不得误红`,
    );
  }

  // 真正**不是**直接渲染位置：值被外层丢掉 / 不是字符串——两套守卫都必须红。
  const redForms = [
    ["&& 丢弃", "{riskText(item.risk) && 42}"],
    ["逗号丢弃", "{(riskText(item.risk), 42)}"],
    ["void 丢弃", "{void riskText(item.risk)}"],
    ["String 包一层", "{String(riskText(item.risk))}"],
    ["?? 兜底", '{riskText(item.risk) ?? "—"}'],
    ["带静态文本模板", "{`风险 ${riskText(item.risk)}`}"],
  ];
  for (const [form, expression] of redForms) {
    const src = REVIEW_PROBE.replace("{riskText(item.risk)}", expression);
    assert.notEqual(src, REVIEW_PROBE, `夹具变异「${form}」未生效`);
    assert.ok(
      reviewProblems(parseProbe(src), "review-mutation").length > 0,
      `非渲染位置「${form}」必须变红（与既有守卫同口径）`,
    );
  }
});

/* ---------- 回归钉：risk 徽标的外层正向守卫（R424-M1） ---------- */

// 把 `item.risk !== undefined &&` / `cur.risk !== undefined &&` 改成 `false &&`（或整条删掉）后，
// 徽标**永不渲染**——AC3「risk 数值可见」直接失效。此前两套静态守卫对此全绿，等于没有回归钉。
test("守卫自检 R424-M1：风险徽标的外层正向条件被改成 false / 删掉都必须变红", () => {
  const reviewMutations = [
    [REVIEW_PROBE.replace("{item.risk !== undefined && (", "{false && ("), "改成 false &&"],
    [REVIEW_PROBE.replace("{item.risk !== undefined && (", "{("), "整条删掉"],
    [REVIEW_PROBE.replace("{item.risk !== undefined && (", "{item.reason && ("), "换成别的条件"],
  ];
  for (const [mutated, label] of reviewMutations) {
    assert.notEqual(mutated, REVIEW_PROBE, `复核页夹具变异「${label}」未生效`);
    const problems = reviewProblems(parseProbe(mutated), "review-mutation");
    assert.ok(
      problems.some((problem) => problem.includes("item.risk !== undefined")),
      `复核页外层守卫「${label}」必须变红并指出 item.risk !== undefined，实际：${problems.join(" / ")}`,
    );
  }
  const queueMutations = [
    [QUEUE_PROBE.replace("{cur.risk !== undefined && (", "{false && ("), "改成 false &&"],
    [QUEUE_PROBE.replace("{cur.risk !== undefined && (", "{("), "整条删掉"],
  ];
  for (const [mutated, label] of queueMutations) {
    assert.notEqual(mutated, QUEUE_PROBE, `队列条夹具变异「${label}」未生效`);
    const problems = riskValueProblems(
      parseProbe(mutated),
      "queue-risk-value",
      "queue-mutation",
      "cur.risk !== undefined",
    );
    assert.ok(
      problems.some((problem) => problem.includes("cur.risk !== undefined")),
      `队列条外层守卫「${label}」必须变红并指出 cur.risk !== undefined，实际：${problems.join(" / ")}`,
    );
  }
});

/* ---------- 回归钉：键盘方向是表达式相等，不是文本子串（R424-L1） ---------- */

test("守卫自检 R424-L1：键盘步进非 ±1（i + 10 / i - 10 / i * 2）必须变红，±1 保持绿", (t) => {
  const FIXTURE_DOWN = "Math.min(i + 1, Math.max(0, items.length - 1))";
  const FIXTURE_UP = "Math.max(0, i - 1)";
  const cases = [
    [FIXTURE_DOWN, "Math.min(i + 10, Math.max(0, items.length - 1))", "下一条跳 10"],
    [FIXTURE_DOWN, "Math.min(i * 2, Math.max(0, items.length - 1))", "下一条翻倍"],
    [FIXTURE_UP, "Math.max(0, i - 10)", "上一条跳 10"],
    [FIXTURE_UP, "Math.max(0, i + 1)", "上一条被加"],
  ];
  for (const [from, to, label] of cases) {
    const mutated = KEY_PROBE.replace(from, to);
    assert.notEqual(mutated, KEY_PROBE, `键盘夹具变异「${label}」未生效`);
    const problems = queueKeyboardProblems(
      parseProbe(mutated),
      mutated,
      "key-mutation",
    );
    assert.ok(
      problems.some((problem) => problem.includes("方向")),
      `「${label}」必须报方向错误（文本子串匹配会放行 i + 10），实际：${problems.join(" / ")}`,
    );
  }

  // R430-L2：真实源码的步进表达式从 AST 取，不硬编码 `Math.min(i + 1, …)` 整段文本。
  // 合法重构（块体 + `const next = i + 1; return next`）后仍能定位并施加变异；
  // 定位不到就跳过并给出明确原因，而不是以「真实源码方向变异未生效」误红。
  const derived = realDownStepNode(queueSrc);
  if (!derived) {
    t.skip(
      "真实源码里找不到 ↓/j 分支 setIdx 回调的步进表达式（结构已重构），跳过真实源码变异自检",
    );
    return;
  }
  const stepStart = derived.node.getStart(derived.sf);
  const stepEnd = derived.node.getEnd();
  const stepText = queueSrc.slice(stepStart, stepEnd);
  const mutatedStep = `(${stepText}) + 9`;
  const realMutated =
    queueSrc.slice(0, stepStart) + mutatedStep + queueSrc.slice(stepEnd);
  assert.notEqual(realMutated, queueSrc, "真实源码方向变异未生效");
  assert.ok(
    queueKeyboardProblems(
      parseTsx(QUEUE_FILE, realMutated),
      realMutated,
      QUEUE_FILE,
    ).some((problem) => problem.includes("方向")),
    `真实源码把 ↓/j 步进「${stepText}」改成「${mutatedStep}」必须报方向错误`,
  );
});

/* ---------- 回归钉：块内后续赋值参与步进解析（R438-L1，#434 边界） ---------- */

// 此前 bindings 只记录 `const` / `let` 的初始化式，块内再赋值被忽略：
// `let next = i + 1; next = i + 10; return next;` 仍取 i + 1 ⇒ 守卫假绿（14/14）；
// 真实步进已是 i + 10。下面矩阵把「最后生效赋值」钉进候选集合，同时保住 R430-L1 诱饵过滤。
// 边界：`next = Math.min(next, max)` 这类夹取重写不做完整数据流解析（#434 close note），
// 本守卫只钉简单 `x = <expr>` 的最后一次赋值，不试图证明 clamp 语义。
test("守卫自检 R438-L1：回调块内 let 的后续赋值必须作为最后生效的步进候选（重赋值 i + 10 → 红；无重赋值 → 绿）", () => {
  const DOWN_STEP = "Math.min(i + 1, Math.max(0, items.length - 1))";
  const cases = [
    [
      "R438-L1 重赋值 i + 10",
      "{ let next = i + 1; next = i + 10; return next; }",
      true,
    ],
    ["V2 正常绑定（无重赋值）", "{ let next = i + 1; return next; }", false],
    [
      "V1 诱饵常量 + 直接 return i + 10",
      "{ const next = i + 1; return i + 10; }",
      true,
    ],
    [
      "诱饵重赋值不得污染真正 return 的绑定",
      "{ let next = i + 1; let decoy = i + 1; decoy = i + 10; return next; }",
      false,
    ],
  ];
  for (const [label, expression, expectRed] of cases) {
    const mutated = KEY_PROBE.replace(DOWN_STEP, expression);
    assert.notEqual(mutated, KEY_PROBE, `夹具变异「${label}」未生效`);
    const problems = queueKeyboardProblems(
      parseProbe(mutated),
      mutated,
      "key-reassignment",
    );
    const hasDirectionProblem = problems.some((p) => p.includes("方向"));
    if (expectRed) {
      assert.ok(
        hasDirectionProblem,
        `「${label}」必须报方向错误（只看初始化式会放行重赋值），实际：${problems.join(" / ")}`,
      );
    } else {
      assert.deepEqual(problems, [], `「${label}」不得误红，实际：${problems.join(" / ")}`);
    }
  }
});

/* ---------- 守卫自检：变异即红（夹具） ---------- */

const REVIEW_PROBE = `
function Probe({ item, t }) {
  return (
    <div className="sub2">
      {item.risk !== undefined && (
        <span className="rv-risk num" data-testid="rv-risk-value">
          {" · "}{t("风险")} {riskText(item.risk)}
        </span>
      )}
      {item.reason && (
        <span className="rv-reason" data-testid="rv-skip-reason"> · {reasonLabel(item.reason, t)}</span>
      )}
    </div>
  );
}
`;

const QUEUE_PROBE = `
function Probe({ cur, t }) {
  return (
    <div className="queue-head">
      <span className="queue-hint">↑↓ 切换 · ⏎ 接受并前进 · I 忽略</span>
      {cur.risk !== undefined && (
        <span className="conf-badge" data-testid="queue-risk-value">{t("风险")} {riskText(cur.risk)}</span>
      )}
      {cur.reason && (
        <span className="queue-sub" data-testid="review-queue-skip-reason">
          {" · "}{reasonLabel(cur.reason, t)}
        </span>
      )}
    </div>
  );
}
`;

const KEY_PROBE = `
useEffect(() => {
  const onKey = (e) => {
    if (e.key === "ArrowDown" || e.key === "j") {
      e.preventDefault();
      setIdx((i) => Math.min(i + 1, Math.max(0, items.length - 1)));
    } else if (e.key === "ArrowUp" || e.key === "k") {
      e.preventDefault();
      setIdx((i) => Math.max(0, i - 1));
    } else if (e.key === "Enter") {
      e.preventDefault();
      void accept();
    } else if (e.key === "i" || e.key === "I") {
      e.preventDefault();
      void ignore();
    }
  };
  window.addEventListener("keydown", onKey);
  return () => window.removeEventListener("keydown", onKey);
});
function Hint() {
  return <span className="queue-hint">↑↓ 切换 · ⏎ 接受并前进 · I 忽略</span>;
}
`;

const ROW_PROBE = `
<div role="button" tabIndex={0} onKeyDown={(e) => { if (e.key === "Enter") onOpen(); }} />
`;

const parseProbe = (src) => parseTsx("probe.tsx", src);

test("守卫自检：合规夹具必须全绿（防止守卫自己误红）", () => {
  assert.deepEqual(
    reviewProblems(parseProbe(REVIEW_PROBE), "review-probe"),
    [],
    "合规复核页夹具不得误红",
  );
  assert.deepEqual(
    riskValueProblems(
      parseProbe(QUEUE_PROBE),
      "queue-risk-value",
      "queue-probe",
      "cur.risk !== undefined",
    ),
    [],
    "合规队列条风险夹具不得误红",
  );
  assert.deepEqual(
    queueReasonProblems(parseProbe(QUEUE_PROBE), "queue-probe"),
    [],
    "合规队列条原因夹具不得误红",
  );
  assert.deepEqual(
    queueKeyboardProblems(parseProbe(KEY_PROBE), KEY_PROBE, "key-probe"),
    [],
    "合规键盘夹具不得误红",
  );
  assert.deepEqual(
    rowEnterProblems(parseProbe(ROW_PROBE), "row-probe"),
    [],
    "合规复核行夹具不得误红",
  );
});

test("守卫自检：复核页删挂点 / 换常量 / 绕 reasonLabel / 删守卫 / 条件包调用都必须变红", () => {
  const mutations = [
    [
      REVIEW_PROBE.replace(' data-testid="rv-risk-value"', ""),
      "rv-risk-value",
      "删风险挂点",
    ],
    [
      REVIEW_PROBE.replace(' data-testid="rv-skip-reason"', ""),
      "rv-skip-reason",
      "删原因挂点",
    ],
    [
      REVIEW_PROBE.replace('{t("风险")} {riskText(item.risk)}', '{t("风险")} 42'),
      "riskText",
      "风险改常量",
    ],
    [
      REVIEW_PROBE.replace(
        "{reasonLabel(item.reason, t)}",
        "{item.reason}",
      ),
      "reasonLabel",
      "原因绕过映射/兜底",
    ],
    [
      REVIEW_PROBE.replace("item.reason && ", ""),
      "item.reason",
      "删缺失原因守卫",
    ],
    [
      REVIEW_PROBE.replace(
        "{reasonLabel(item.reason, t)}",
        "{false && reasonLabel(item.reason, t)}",
      ),
      "直接渲染位置",
      "原因调用被 false && 包住",
    ],
    [
      REVIEW_PROBE.replace(
        "{riskText(item.risk)}",
        "{false && riskText(item.risk)}",
      ),
      "直接渲染位置",
      "风险调用被 false && 包住",
    ],
  ];
  for (const [mutated, expected, label] of mutations) {
    assert.notEqual(mutated, REVIEW_PROBE, `夹具变异「${label}」未生效`);
    const problems = reviewProblems(parseProbe(mutated), "review-mutation");
    assert.ok(problems.length > 0, `「${label}」必须变红（当前守卫放行了）`);
    assert.ok(
      problems.join("\n").includes(expected),
      `「${label}」的诊断须提到 ${expected}，实际：${problems.join(" / ")}`,
    );
  }
});

test("守卫自检：队列条风险挂点 / 数值口径变异必须变红", () => {
  const mutations = [
    [
      QUEUE_PROBE.replace(' data-testid="queue-risk-value"', ""),
      "queue-risk-value",
      "删队列风险挂点",
    ],
    [
      QUEUE_PROBE.replace("riskText(cur.risk)", "42"),
      "riskText",
      "队列风险改常量",
    ],
    [
      QUEUE_PROBE.replace(
        "{riskText(cur.risk)}",
        "{false && riskText(cur.risk)}",
      ),
      "直接渲染位置",
      "队列风险被 false && 包住",
    ],
  ];
  for (const [mutated, expected, label] of mutations) {
    assert.notEqual(mutated, QUEUE_PROBE, `夹具变异「${label}」未生效`);
    const problems = riskValueProblems(
      parseProbe(mutated),
      "queue-risk-value",
      "queue-mutation",
      "cur.risk !== undefined",
    );
    assert.ok(problems.length > 0, `「${label}」必须变红（当前守卫放行了）`);
    assert.ok(
      problems.join("\n").includes(expected),
      `「${label}」的诊断须提到 ${expected}，实际：${problems.join(" / ")}`,
    );
  }
});

test("守卫自检：队列条原因删挂点 / 硬编码 / 删守卫 / 绕过 reasonLabel 都必须变红", () => {
  const mutations = [
    [
      QUEUE_PROBE.replace(' data-testid="review-queue-skip-reason"', ""),
      "review-queue-skip-reason",
      "删队列原因挂点",
    ],
    [
      QUEUE_PROBE.replace("{reasonLabel(cur.reason, t)}", "{固定原因}"),
      "reasonLabel",
      "队列原因硬编码",
    ],
    [
      QUEUE_PROBE.replace("cur.reason && ", ""),
      "cur.reason",
      "删队列缺失原因守卫",
    ],
    [
      // #727 R3 的回归形态：退回「原样铺 cur.reason」，用户会看到内部码。
      QUEUE_PROBE.replace("{reasonLabel(cur.reason, t)}", "{cur.reason}"),
      "reasonLabel",
      "队列原因绕过映射",
    ],
    [
      QUEUE_PROBE.replace("reasonLabel(cur.reason, t)", "reasonLabel(cur.reason)"),
      "2 个实参",
      "队列原因漏传 t",
    ],
  ];
  for (const [mutated, expected, label] of mutations) {
    assert.notEqual(mutated, QUEUE_PROBE, `夹具变异「${label}」未生效`);
    const problems = queueReasonProblems(parseProbe(mutated), "queue-mutation");
    assert.ok(problems.length > 0, `「${label}」必须变红（当前守卫放行了）`);
    assert.ok(
      problems.join("\n").includes(expected),
      `「${label}」的诊断须提到 ${expected}，实际：${problems.join(" / ")}`,
    );
  }
});

test("守卫自检：删键盘分支 / 监听 / 提示 / 动作换错 / 方向对调 / 缺 preventDefault 都必须变红", () => {
  const noJ = KEY_PROBE.replace(' || e.key === "j"', "");
  assert.notEqual(noJ, KEY_PROBE, "键盘夹具变异未生效");
  assert.ok(
    queueKeyboardProblems(parseProbe(noJ), noJ, "key-mutation").some((p) =>
      p.includes('"j"'),
    ),
    "删 j 分支必须变红",
  );

  const noListener = KEY_PROBE.replace(
    'window.addEventListener("keydown", onKey);',
    "",
  );
  assert.ok(
    queueKeyboardProblems(parseProbe(noListener), noListener, "key-mutation").some(
      (p) => p.includes("addEventListener"),
    ),
    "删 keydown 监听必须变红",
  );

  const noHint = KEY_PROBE.replace(QUEUE_HINT, "");
  assert.ok(
    queueKeyboardProblems(parseProbe(noHint), noHint, "key-mutation").some((p) =>
      p.includes("快捷键提示"),
    ),
    "删快捷键提示必须变红",
  );

  // 核心回归：Enter 的动作从 accept 换成 ignore（评审实测旧守卫仍绿）
  const swappedAction = KEY_PROBE.replace("void accept();", "void ignore();");
  assert.notEqual(swappedAction, KEY_PROBE, "accept→ignore 变异未生效");
  assert.ok(
    queueKeyboardProblems(
      parseProbe(swappedAction),
      swappedAction,
      "key-mutation",
    ).some((p) => p.includes("accept")),
    "accept() 换成 ignore() 必须变红",
  );

  // 同一条自检也直接跑真实源码：把 `void accept();` 注入成 `void ignore();`
  const realSwapped = queueSrc.replace("void accept();", "void ignore();");
  assert.notEqual(realSwapped, queueSrc, "真实源码 accept→ignore 变异未生效");
  assert.ok(
    queueKeyboardProblems(
      parseTsx(QUEUE_FILE, realSwapped),
      realSwapped,
      QUEUE_FILE,
    ).some((p) => p.includes("accept")),
    "真实源码 accept() 换成 ignore() 必须变红",
  );

  const swappedDirection = KEY_PROBE.replace(
    "Math.min(i + 1, Math.max(0, items.length - 1))",
    "Math.max(0, i - 1)",
  );
  assert.ok(
    queueKeyboardProblems(
      parseProbe(swappedDirection),
      swappedDirection,
      "key-mutation",
    ).some((p) => p.includes("方向")),
    "j 分支方向对调必须变红",
  );

  const noPreventDefault = KEY_PROBE.replace("e.preventDefault();", "");
  assert.ok(
    queueKeyboardProblems(
      parseProbe(noPreventDefault),
      noPreventDefault,
      "key-mutation",
    ).some((p) => p.includes("preventDefault")),
    "删 preventDefault 必须变红",
  );

  const noEnter = ROW_PROBE.replace('e.key === "Enter"', 'e.key === "Space"');
  assert.ok(
    rowEnterProblems(parseProbe(noEnter), "row-mutation").some((p) =>
      p.includes("Enter"),
    ),
    "复核行 Enter 比较被换必须变红",
  );

  const noOpen = ROW_PROBE.replace("onOpen();", "");
  assert.ok(
    rowEnterProblems(parseProbe(noOpen), "row-mutation").some((p) =>
      p.includes("onOpen"),
    ),
    "复核行 onOpen() 被删必须变红",
  );
});
