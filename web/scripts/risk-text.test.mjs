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

// ---------- 结构守卫（AST 判定；#360 取代「正则 + 400 字符窗口」） ----------
//
// 目标没变：复核页 / 队列条的**风险徽标**必须把**当前条目自己的 risk** 交给 riskText() 渲染，
// 不得退回内联常量或 Math.round。
//
// 判定口径：
//   1) 用 TypeScript AST 定位风险徽标渲染点：
//      - ReviewPage.tsx：className 字符串里含 `rv-risk` 的 JSX 元素；
//      - QueueBar.tsx：className 字符串里含 `conf-badge` 且子树渲染了 t("风险") 的 JSX 元素。
//   2) 徽标内必须存在 `riskText(<表达式>)`，且实参**解析回**条目路径（`item.risk` / `cur.risk`）。
//      只接受不改变求值的包装与绑定：
//        - 多层括号 / `as` / `<T>` 断言 / `!` / `satisfies`；
//        - 本地别名 `const r = item.risk; riskText(r)`（可链式，作用域取最近的块）；
//        - `item["risk"]`（字符串下标等价于点访问）。
//      解析不出来的实参（字面量、计算式、别的属性、未知标识符）一律算回归。
//   3) 徽标内不得出现 `Math.round(...item.risk...)`。
//
// 为什么必须是 AST（#360 R1/R2）：注释是 trivia、不是语法节点，所以「渲染常量 42、原调用留在
// 注释里」不会再被当成证据（旧的正则 + 窗口写法会绿）；反过来 AST 不看格式，多一层括号 /
// 换行 / 本地别名都不会误红（旧写法会红）。
//
// 已知边界（别把守卫当完备证明）：
//   - **不覆盖注释**：注释里的 riskText(...) / Math.round(...) 既不算证据、也不会误报；
//   - **不覆盖死代码 / 不可达分支**：只要徽标子树里存在正确调用就通过，不判定该分支是否真的会
//     执行（例如 `false && riskText(item.risk)`，或放在永不调用的内部函数里）；
//   - 不解析跨函数别名、跨文件导出、解构（`const { risk } = item`）与 `this.x` 形态；
//   - 实参判定是**路径文本**匹配：形如 `item.risk` 即通过，不追 `item` 本身从哪来
//     （局部遮蔽成对象字面量同样通过；这是旧写法的同一盲区，不是本次新引入的）；
//   - 不认 `riskText` 自身的别名 / 命名空间导入（`import { riskText as rt }`、`R.riskText(...)`），
//     这类改写会让守卫变红（响亮失败）——若确要采用，请同步扩展本守卫的调用识别；
//   - 文件内重定义 `riskText`（遮蔽导入）不算证据，会被单独判红。
//   - 徽标定位依赖 `rv-risk` + `conf-badge` / `t("风险")` 这两个渲染标记；改名会让守卫变红
//     （响亮失败），请连同本守卫一起更新。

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

/** 语句容器（SourceFile / Block / ModuleBlock / CaseBlock）的语句列表；其它节点返回 null。 */
function statementListsOf(node) {
  if (ts.isSourceFile(node) || ts.isBlock(node) || ts.isModuleBlock(node)) {
    return [node.statements];
  }
  if (ts.isCaseBlock(node)) return node.clauses.map((clause) => clause.statements);
  return null;
}

/**
 * 从使用点向外找**最近的**同名 `const` / `let` 绑定，返回其初始化式。
 * 只处理同块内、声明位置在前的绑定；没有绑定（例如参数 / import）时返回 null。
 */
function initializerInScope(useNode, name) {
  for (let scope = useNode.parent; scope; scope = scope.parent) {
    const lists = statementListsOf(scope);
    if (!lists) continue;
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
    if (found) return found.initializer ?? null;
  }
  return null;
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
    const initializer = initializerInScope(node, node.text);
    if (initializer && !seen.has(initializer)) {
      seen.add(initializer);
      try {
        const resolved = pathOf(initializer, seen);
        if (resolved) return resolved;
      } finally {
        seen.delete(initializer);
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

/** JSX 开标签上指定属性的**字符串字面量**值；不是字面量（例如表达式）时返回 null。 */
function jsxStringAttribute(opening, name) {
  for (const attribute of opening.attributes.properties) {
    if (
      ts.isJsxAttribute(attribute) &&
      attribute.name.getText() === name &&
      attribute.initializer &&
      ts.isStringLiteral(attribute.initializer)
    ) {
      return attribute.initializer.text;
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

/** 复核页风险徽标：className 里带 `rv-risk`。 */
function isReviewRiskBadge(element) {
  const className = jsxStringAttribute(element.openingElement, "className");
  return className !== null && /\brv-risk\b/.test(className);
}

/** 队列条风险徽标：className 里带 `conf-badge`，且子树渲染了 `t("风险")`。 */
function isQueueRiskBadge(element) {
  const className = jsxStringAttribute(element.openingElement, "className");
  return className !== null && /\bconf-badge\b/.test(className) && containsRiskLabel(element);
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
      return ts.isIdentifier(node.name) && node.name.text === "riskText";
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
        "若是有意重命名渲染标记，请同步更新本守卫",
    );
    return problems;
  }

  let callCount = 0;
  let evidence = 0;
  for (const badge of badges) {
    for (const call of collectNodes(badge, isRiskTextCall)) {
      callCount += 1;
      if (call.arguments.length !== 1) {
        problems.push(
          `${file}:${lineOf(sf, call)} riskText(...) 必须只接收一个实参（徽标只渲染一个风险值），` +
            `实际 ${call.arguments.length} 个`,
        );
        continue;
      }
      const path = pathOf(call.arguments[0], new Set());
      if (path === spec.property) {
        evidence += 1;
      } else {
        problems.push(
          `${file}:${lineOf(sf, call)} 风险徽标里的 riskText(...) 实参必须解析回条目自己的 ` +
            `${spec.property}，实际解析为 ${path ?? JSON.stringify(call.arguments[0].getText(sf))}`,
        );
      }
    }
    for (const call of collectNodes(badge, isMathRoundCall)) {
      if (call.arguments.some((argument) => containsPath(argument, spec.property))) {
        problems.push(
          `${file}:${lineOf(sf, call)} 风险徽标不得内联 Math.round(${spec.property}…) 绕开 riskText()`,
        );
      }
    }
  }

  if (evidence === 0) {
    problems.push(
      `${file}: ${spec.where}风险徽标必须用条目自己的 ${spec.property} 调 riskText(...) 渲染` +
        `（改成常量 / 别的值即视为回归${
          callCount === 0 ? "；当前徽标里一个 riskText(...) 调用都没有" : ""
        }）`,
    );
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
      if ((element.propertyName ?? element.name).text === "riskText") return [];
    }
  }
  return [`${file}: 必须从 riskText 模块（模块路径以 riskText 结尾）具名导入 riskText`];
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

const REVIEW_PROBE = ({ prelude = "", expression }) =>
  [
    'import { riskText } from "./riskText";',
    "function Row({ item, t }: Props) {",
    prelude ? `  ${prelude}` : null,
    "  return (",
    "    <div>",
    "      {item.risk !== undefined && (",
    '        <span className="rv-risk num">',
    `          {" · "}{t("风险")} ${expression}`,
    "        </span>",
    "      )}",
    "    </div>",
    "  );",
    "}",
    "",
  ]
    .filter((line) => line !== null)
    .join("\n");

const QUEUE_PROBE = ({ prelude = "", expression }) =>
  [
    'import { riskText } from "../review/riskText";',
    "function Bar({ cur, t }: Props) {",
    prelude ? `  ${prelude}` : null,
    "  return (",
    '    <div className="queue-head">',
    "      {cur.risk !== undefined && (",
    '        <span className="conf-badge">{t("风险")} ' + expression + "</span>",
    "      )}",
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
