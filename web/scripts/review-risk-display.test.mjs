import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import ts from "typescript";
import { reasonLabel } from "../src/features/review/reasonLabel.ts";

/**
 * #11 AC3 窄切片：复核队列的 risk 数值 / 跳过原因在 UI 上可见、可断言。
 *
 * 口径与边界（先说清楚，别把静态守卫当运行证明）：
 *   - 这是 **静态源码守卫**，不是浏览器渲染证明。web/ 没有 jsdom / React 测试
 *     运行时，`npm test` 是纯 Node；本文件不引入任何新依赖，只证明源码里存在
 *     带稳定 data-testid 的 JSX 元素，且其渲染子树确实把条目自己的字段交给
 *     riskText() / reasonLabel()。真实显示效果仍由 e2e 覆盖（不在本切片范围）。
 *   - riskText() / reasonLabel() 是纯函数，Node 24 的类型剥离让 .ts 可直接 import；
 *     「未知原因码兜底」用真正的运行时断言，而不是读源码文本。
 *   - 每条守卫都有自检夹具：删挂点 / 换常量 / 绕过 reasonLabel / 删守卫条件 /
 *     删键盘分支都会让对应用例变红（见文件末尾「守卫自检」）。
 *
 * 键盘流说明：issue 里提到的 J/K/A/R/S 在 ReviewPage 中**未实现**，这是已登记的
 * 产品缺口（#216 / T42，见 web/e2e/inventory/operation-lines.mjs:97 与
 * docs/06-automation.md:128），本守卫不能去钉一个不存在的东西。这里钉住的是
 * 当前真实存在的键盘流：队列条 j/k/Enter/i（↑↓ 切换、⏎ 接受、I 忽略）+ 复核行
 * Enter 打开抽屉，确保本次 AC3 改动没有打断它。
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

/** 元素「渲染子树」里的具名调用；属性值里的调用不算可见文本。 */
function renderedCalls(element, sf, calleeName) {
  const out = [];
  const visit = (node) => {
    if (ts.isJsxAttribute(node)) return;
    if (
      ts.isCallExpression(node) &&
      ts.isIdentifier(node.expression) &&
      node.expression.text === calleeName
    ) {
      out.push(node);
    }
    ts.forEachChild(node, visit);
  };
  for (const child of element.children) visit(child);
  return out;
}

function hasRiskLabel(element, sf) {
  return renderedCalls(element, sf, "t").some(
    (call) =>
      call.arguments.length > 0 &&
      ts.isStringLiteral(call.arguments[0]) &&
      call.arguments[0].text === "风险",
  );
}

/* ---------- 守卫主体：返回问题列表（空数组 = 通过） ---------- */

/** 风险数值徽标：恰好一个稳定挂点，且子树渲染 riskText(条目自己的 risk)。 */
function riskValueProblems(sf, testId, expectedPath, where) {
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
  const calls = renderedCalls(badge, sf, "riskText");
  if (calls.length === 0) {
    problems.push(
      `${where}: data-testid="${testId}" 的渲染子树里没有 riskText(...)——risk 数值不再走统一口径`,
    );
  }
  for (const call of calls) {
    if (call.arguments.length !== 1) {
      problems.push(
        `${where}: riskText(...) 必须只接收 1 个实参（徽标只显示一个风险值），实际 ${call.arguments.length} 个`,
      );
    } else if (norm(call.arguments[0], sf) !== expectedPath) {
      problems.push(
        `${where}: riskText(...) 实参须解析回 ${expectedPath}，实际 ${call.arguments[0].getText(sf)}`,
      );
    }
  }
  if (!hasRiskLabel(badge, sf)) {
    problems.push(
      `${where}: data-testid="${testId}" 的渲染子树里缺少 t("风险") 文案——数值失去可见含义`,
    );
  }
  return problems;
}

/** 跳过/推荐原因：恰好一个稳定挂点，走 reasonLabel(item.reason, t)，且缺失原因不渲染空徽标。 */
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
  const calls = renderedCalls(span, sf, "reasonLabel");
  if (calls.length !== 1) {
    problems.push(
      `${where}: data-testid="rv-skip-reason" 的渲染子树里须恰好有 1 个 reasonLabel(...)（当前 ${calls.length} 个）` +
        "——原因必须走映射/兜底，不能直接铺内部机器码",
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
  // 当前写法是 {item.reason && (<span ...>...</span>)}。TSX 会给 `( … )` 生成
  // ParenthesizedExpression，先脱掉括号，再要求它是 `item.reason && …` 的右操作数。
  let node = span;
  while (node.parent && ts.isParenthesizedExpression(node.parent)) {
    node = node.parent;
  }
  const parent = node.parent;
  const guarded =
    ts.isBinaryExpression(parent) &&
    parent.operatorToken.kind === ts.SyntaxKind.AmpersandAmpersandToken &&
    parent.right === node &&
    norm(parent.left, sf) === "item.reason";
  if (!guarded) {
    problems.push(
      `${where}: data-testid="rv-skip-reason" 必须由 item.reason && 守卫——缺失原因时不得渲染空徽标`,
    );
  }
  return problems;
}

/* ---------- 键盘流守卫 ---------- */

function isKeyAccess(node) {
  return (
    ts.isPropertyAccessExpression(node) && node.name.text === "key"
  );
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
  const keys = keyComparisons(sf);
  for (const key of ["ArrowDown", "j", "ArrowUp", "k", "Enter", "i", "I"]) {
    if (!keys.has(key)) {
      problems.push(
        `${where}: 队列条键盘流缺少 e.key === "${key}" 分支（现有 j/k/Enter/i 流不得回归）`,
      );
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
    if (
      ts.isJsxAttribute(node) &&
      node.name.getText(sf) === "onKeyDown"
    ) {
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
  let callsOpen = 0;
  walk(fn.body, (node) => {
    if (
      ts.isCallExpression(node) &&
      ts.isIdentifier(node.expression) &&
      node.expression.text === "onOpen"
    ) {
      callsOpen += 1;
    }
  });
  if (callsOpen === 0) {
    problems.push(`${where}: 复核行 onKeyDown 不再调用 onOpen()——Enter 打开抽屉被移除`);
  }
  return problems;
}

function reviewProblems(sf, where) {
  return [
    ...riskValueProblems(sf, "rv-risk-value", "item.risk", where),
    ...reasonProblems(sf, where),
  ];
}

/* ---------- 真实文件断言 ---------- */

test("复核页 risk 数值：稳定挂点 rv-risk-value + riskText(item.risk) 可见渲染", () => {
  const problems = riskValueProblems(
    parseTsx(REVIEW_FILE, reviewSrc),
    "rv-risk-value",
    "item.risk",
    REVIEW_FILE,
  );
  assert.deepEqual(problems, [], problems.join("\n"));
});

test("复核页跳过/推荐原因：稳定挂点 rv-skip-reason + reasonLabel(item.reason, t) + 缺失原因不渲染", () => {
  const problems = reasonProblems(parseTsx(REVIEW_FILE, reviewSrc), REVIEW_FILE);
  assert.deepEqual(problems, [], problems.join("\n"));
});

test("队列条 risk 数值：稳定挂点 queue-risk-value + riskText(cur.risk) 可见渲染", () => {
  const problems = riskValueProblems(
    parseTsx(QUEUE_FILE, queueSrc),
    "queue-risk-value",
    "cur.risk",
    QUEUE_FILE,
  );
  assert.deepEqual(problems, [], problems.join("\n"));
});

test("现有键盘流不回归：队列条 j/k/Enter/i + 复核行 Enter 打开（J/K/A/R/S 未实现，见 #216/T42）", () => {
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
function Probe({ cur }) {
  return (
    <div className="queue-head">
      <span className="queue-hint">↑↓ 切换 · ⏎ 接受并前进 · I 忽略</span>
      {cur.risk !== undefined && (
        <span className="conf-badge" data-testid="queue-risk-value">{t("风险")} {riskText(cur.risk)}</span>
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
    } else if (e.key === "ArrowUp" || e.key === "k") {
      e.preventDefault();
    } else if (e.key === "Enter") {
      e.preventDefault();
    } else if (e.key === "i" || e.key === "I") {
      e.preventDefault();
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
    riskValueProblems(parseProbe(QUEUE_PROBE), "queue-risk-value", "cur.risk", "queue-probe"),
    [],
    "合规队列条夹具不得误红",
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

test("守卫自检：删挂点 / 换常量 / 绕 reasonLabel / 删缺失守卫都必须变红", () => {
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
      REVIEW_PROBE.replace("riskText(item.risk)", "riskText(item.score)"),
      "item.risk",
      "风险换字段",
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
  ];
  for (const [mutated, expected, label] of mutations) {
    assert.notEqual(mutated, REVIEW_PROBE, `夹具变异「${label}」未生效`);
    const problems = reviewProblems(parseProbe(mutated), "review-mutation");
    assert.ok(
      problems.length > 0,
      `「${label}」必须变红（当前守卫放行了）`,
    );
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
      QUEUE_PROBE.replace("riskText(cur.risk)", "riskText(cur.score)"),
      "cur.risk",
      "队列风险换字段",
    ],
  ];
  for (const [mutated, expected, label] of mutations) {
    assert.notEqual(mutated, QUEUE_PROBE, `夹具变异「${label}」未生效`);
    const problems = riskValueProblems(
      parseProbe(mutated),
      "queue-risk-value",
      "cur.risk",
      "queue-mutation",
    );
    assert.ok(problems.length > 0, `「${label}」必须变红（当前守卫放行了）`);
    assert.ok(
      problems.join("\n").includes(expected),
      `「${label}」的诊断须提到 ${expected}，实际：${problems.join(" / ")}`,
    );
  }
});

test("守卫自检：删键盘分支 / 监听 / 提示 / Enter 打开都必须变红", () => {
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
