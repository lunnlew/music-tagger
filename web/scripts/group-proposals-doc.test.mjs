import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import ts from "typescript";

// 本守卫锁定 web/src/features/review/groupProposals.ts 的**注释口径**（纯注释，零行为变更）：
//
//  1) #154 裁决（选项 1「分组优先」）：注释必须写明「分组优先」与「跨组不保证严格全局风险序」。
//  2) R282-M1（#285）：注释不得把「组内按风险降序」写成无条件不变量。
//     该说法只在**默认排序**下成立（highFirst = false，入参来自 /api/scrape/proposals，
//     后端已按 risk 降序）；切到「排序：置信度高」后入参按 score 降序重排，组内随之
//     变成置信度序；「已处理」tab 的入参直接取自本地 Map、不排序。
//     注：按 R282-M1 修法 1 只改注释与测试措辞；修法 2（让组内恒为风险序）属产品口径
//     变更，须回 #154 由 owner 裁决，自动化不得自行决定。
//
// 本守卫是**措辞快照**，不是语义判定器：下面的正面断言用的是精确子串，换个同义词就会变红。
// 若只是注释措辞调整，请同步更新本守卫；若断言真的失败，先确认是不是语义回归
// （R282-M1 / R282-L1），再决定改注释还是改守卫。
//
// R282-L1（#286）—— 负向断言为何收窄：
//   旧守卫是 `!source.includes("不破坏风险序")`：对**整个源文件**做裸子串匹配，
//   既分不清注释与代码字符串，又会被无关措辞误伤——例如将来在别的语境写出
//   「组内不破坏风险序（组间不保证）」这类**正确**表述，同样会让守卫变红。
//   现在把负向断言收窄为两点：
//     (a) 作用域从「整个源文件」缩到「注释文本」（JSDoc 块 + 行注释），不再扫代码字符串；
//     (b) 目标从通用片段「不破坏风险序」缩到**被 #154 裁决否定的那几句**：
//         #154 实际否定过两个措辞——16531b3 的「调用方已按风险排好序，所以分组不破坏风险序。」
//         与 baeb775 的「所以不破坏风险序」。故用连接词不敏感的正则
//         /(所以|因此|故)[^。；\n]{0,12}不破坏风险序/ 一次覆盖两个，
//         同时不误伤**不带连接词**的正确表述「组内不破坏风险序（组间不保证）」。
//   正面断言则改为对注释块做整体形状断言（逐句检查），比裸子串稳，也不会被别处的
//   无关措辞带偏。
//
// R290-L1（PR #290 评审）—— 注释作用域改用 TypeScript AST 的 comment trivia：
//   旧实现里，行注释取自 `codeOnly`（剥掉字符串字面量后的源码副本），但**块注释仍从
//   原始 `source` 取**（`source.match(/\/\*[\s\S]*?\*\//g)`）。于是源码里一旦出现含
//   `/* ... */` 的**字符串字面量**（例如 `const s = "/* 所以不破坏风险序 */"`），
//   该片段会被当成注释进入作用域，负向断言 / 形状断言**误报**。
//   属「未触发的前提」（当前文件没有这种写法），但守卫本身不该留着这个误报面。
//   修法：改用 TypeScript AST 的 comment trivia 定位注释——字符串、模板字符串、正则字面量
//   里的 `/* */`、`//` 一律不算注释。
//
// R296-H1（#300）—— 走查必须覆盖**标点 token**：
//   R290-L1 的正文实现只走 `ts.forEachChild(node, visit)`，而 `forEachChild` **只回调节点**，
//   不访问逗号 / 花括号 / 分号这类标点 token。trivia 只存在于两个 token 之间，挂在逗号上的
//   注释（`f(a, /* c */ b)`、`{ a: 1, /* c */ b: 2 }`、函数体最后一行……）节点走查永远取不到
//   ——实测 13 个语法位置里 **8 个漏检**，旧实现（逐行正则）这 8 处全都命中。后果是守卫由
//   「响亮失败」退化为「静默放行」（fail open）：日后把这些措辞写进对象字面量 / 参数，
//   `npm test` 会放行。
//   修法：把走查从「节点」扩到「**节点 + token**」——用 `node.getChildren()` 递归
//   （它会返回标点 token）。节点与 token 都按「leading trivia + trailing trivia」两处取。
//   ⚠️ 不要改用裸 `ts.createScanner(..., skipTrivia=false)`：脱离解析器上下文时，正则字面量
//   会在 `/` 处被当运算符扫，实测在真实文件上只吐 2 个注释 token、漏掉 4 条真实注释。
//   双向保证：真实文件的注释覆盖与旧实现**逐条一致**（下方用「新旧实现注释集合相等」守着），
//   同时误报面更小。

const source = readFileSync(
  new URL("../src/features/review/groupProposals.ts", import.meta.url),
  "utf8",
);

/**
 * 旧实现（#296 之前）的注释提取：**只作测试对照 oracle**，不是生产口径。
 * 本次改造要守住的不变量是「新实现的注释覆盖不比旧实现窄」，所以把旧实现原样留下来对拍。
 * （它自身有已知误报面：字符串字面量里的块注释定界符会被当成块注释——那正是 R290-L1 要修的，
 * 真实文件上没有这种写法，故对拍成立。）
 *
 * @param {string} src 源码文本
 * @returns {string[]} 注释文本，块注释在前、行注释在后；行注释已去掉 `//` 前缀
 */
function commentTextsByRegex(src) {
  const codeOnly = src.replace(/(['"`])(?:\\.|(?!\1)[^\\\r\n])*\1/g, '""');
  return [
    ...(src.match(/\/\*[\s\S]*?\*\//g) ?? []),
    ...codeOnly
      .split("\n")
      .map((line) => {
        const m = line.match(/(^|[^:])\/\/(.*)$/);
        return m ? m[2] : "";
      })
      .filter(Boolean),
  ];
}

/**
 * 用 TypeScript AST 的 comment trivia 提取注释文本（块注释 + 行注释）。
 *
 * 只有**真注释**会被收进来：字符串字面量、模板字符串、正则字面量里的块注释定界符、
 * 行注释定界符都不是注释——trivia 扫描遇到任何 token 就停，不会钻进字面量内部。
 *
 * 覆盖范围 = **AST 节点 + token 走查能定位到的注释**。trivia 只存在于两个 token 之间，
 * 所以走查必须下到**标点 token**（逗号 / 花括号 / 分号……）：`ts.forEachChild` 只回调节点，
 * 挂在逗号上的同行注释它取不到（R296-H1）。这里改用 `node.getChildren()` 递归——它把
 * 标点 token 一并返回——于是每个 token 前后的 trivia 都被扫到，包括「孤儿位置」
 * （块内最后一条语句之后、注释独占的块、class 收尾花括号之前、对象字面量内、else 之前）。
 *
 * @param {string} src 源码文本
 * @returns {string[]} 注释文本，按源码位置排序；行注释已去掉 `//` 前缀
 */
function commentTextsByAst(src) {
  const sf = ts.createSourceFile(
    "groupProposals.ts",
    src,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  /** @type {Map<string, { pos: number, end: number }>} */
  const ranges = new Map();
  const add = (pos, end) => ranges.set(`${pos}:${end}`, { pos, end });
  /**
   * 取一个 token / 节点两侧的 trivia：
   *  - leading：它之前那段（往后扫到它本身为止的注释）；
   *  - trailing：它之后、**同一行**的注释。
   * 两者合起来覆盖「上一个 token 之后 → 这个 token → 下一个 token 之前」两侧的空隙。
   */
  const visit = (node) => {
    for (const r of ts.getLeadingCommentRanges(src, node.getFullStart()) ?? []) {
      add(r.pos, r.end);
    }
    for (const r of ts.getTrailingCommentRanges(src, node.getEnd()) ?? []) {
      add(r.pos, r.end);
    }
    // getChildren() 会把标点 token（逗号 / 花括号 / 分号……）一并返回，
    // 这是与 ts.forEachChild 的关键区别（后者只回调节点，R296-H1 的根因）。
    for (const child of node.getChildren()) visit(child);
  };
  visit(sf);
  return [...ranges.values()]
    .sort((a, b) => a.pos - b.pos)
    .map(({ pos, end }) => {
      const text = src.slice(pos, end);
      // 行注释去掉 `//` 前缀（与旧实现口径一致）；块注释保留 `/* */` 原样。
      return text.startsWith("//") ? text.slice(2) : text;
    });
}

/**
 * 注释作用域：负向断言与形状断言的作用域（行注释已去掉 `//`，以换行连接）。
 * @param {string} src 源码文本
 * @returns {string} 注释文本
 */
function extractCommentScope(src) {
  return commentTextsByAst(src).join("\n");
}

/** 源码里 AST 节点 + token 走查能定位到的注释文本：负向断言与形状断言的作用域。 */
const commentScope = extractCommentScope(source);

/**
 * groupProposals 声明前紧邻的那段 JSDoc 注释：正面断言的作用域。
 * 声明形式按正则定位（function / const 都认），避免重构声明形式就误报「JSDoc 丢了」。
 */
const declMatch = source.match(/export\s+(?:function|const)\s+groupProposals/);
const declIndex = declMatch?.index ?? -1;
const docStart = source.lastIndexOf("/**", declIndex);
const docEnd = source.lastIndexOf("*/", declIndex);
const groupDoc =
  declIndex >= 0 && docStart >= 0 && docEnd > docStart
    ? source.slice(docStart, docEnd + 2)
    : "";

/** 按「。」「；」切句：中文注释的句子边界，避免换行位置影响判定。 */
const toSentences = (text) =>
  text
    .split(/[。；]/)
    .map((s) => s.trim())
    .filter(Boolean);

/** 「组内按风险降序」的各种可能写法。 */
const RISK_DESC_RE = /风险降序|风险从高到低/;
/** 让组内风险序成立的限定词。 */
const QUALIFIER_RE = /默认排序|入参顺序/;
/** #154 裁决否定掉的措辞：连接词 + 「不破坏风险序」（覆盖 16531b3 / baeb775 两个历史写法）。 */
const DENIED_CLAIM_RE = /(所以|因此|故)[^。；\n]{0,12}不破坏风险序/;

/**
 * 负向断言：注释里不得再出现被 #154 裁决否定的那几句。
 * @param {string} scope 注释文本
 * @param {string} [where] 场景说明（回归测试用，附在报错信息末尾）
 */
const assertNoDeniedClaim = (scope, where = "") => {
  assert.ok(
    !DENIED_CLAIM_RE.test(scope),
    `groupProposals.ts 的注释里不得再出现被 #154 裁决否定的「(所以|因此|故)…不破坏风险序」${where}`,
  );
};

/**
 * 形状断言：注释里凡提到「组内按风险降序」的句子都必须带限定词，
 * 否则就是把条件性事实写成了不变量（R282-M1）。
 * @param {string} scope 注释文本
 * @param {string} [where] 场景说明（回归测试用，附在报错信息末尾）
 */
const assertRiskOrderQualified = (scope, where = "") => {
  for (const sentence of toSentences(scope)) {
    if (!RISK_DESC_RE.test(sentence)) continue;
    assert.ok(
      QUALIFIER_RE.test(sentence),
      `groupProposals.ts 注释里「组内按风险降序」必须限定在默认排序 / 组内保持入参顺序的条件下，这句没有：${sentence}${where}`,
    );
  }
};

test("groupProposals comment documents the accepted #154 分组优先 tradeoff", () => {
  assert.ok(
    groupDoc.length > 0,
    "groupProposals.ts 声明前必须保留它的 JSDoc 注释块（若只是改了声明形式，请同步更新本守卫）",
  );
  assert.ok(
    groupDoc.includes("分组优先"),
    "groupProposals.ts 注释必须写明「分组优先」（#154 裁决，选项 1）——若只是措辞调整，请同步更新本守卫",
  );
  assert.ok(
    groupDoc.includes("跨组不保证严格全局风险序"),
    "groupProposals.ts 注释必须写明「跨组不保证严格全局风险序」——若只是措辞调整，请同步更新本守卫",
  );
  // R282-L1 收窄后的负向断言：作用域限于注释文本，目标是被裁决否定的那几句（连接词不敏感）。
  assertNoDeniedClaim(commentScope);
});

test("groupProposals comment qualifies the in-group risk order (R282-M1)", () => {
  assert.ok(
    groupDoc.includes("组内保持入参顺序"),
    "groupProposals.ts 注释必须写明「组内保持入参顺序」——组内顺序由入参决定，本函数不重排组内条目；若只是措辞调整，请同步更新本守卫",
  );
  assert.ok(
    groupDoc.includes("默认排序"),
    "groupProposals.ts 注释必须写明组内风险序只在默认排序下成立——若只是措辞调整，请同步更新本守卫",
  );
  assert.ok(
    groupDoc.includes("置信度高"),
    "groupProposals.ts 注释必须写明切到「排序：置信度高」后组内不再是风险序——若只是措辞调整，请同步更新本守卫",
  );
  // 整体形状断言：文件内**所有注释**里，凡提到「组内按风险降序」的句子都必须带限定词，
  // 否则就是把条件性事实写成了不变量（R282-M1）。作用域覆盖全部注释，
  // 不止主 JSDoc，避免在别处新加注释时漏过。
  assertRiskOrderQualified(commentScope);
});

// ---- R290-L1：注释作用域必须只收真注释，且不得因此丢掉对真实注释的覆盖 ----

test("注释作用域只收真注释：字符串字面量里的 /* */ 不算注释（R290-L1）", () => {
  const injected = `${source}\nconst __guardProbe = "/* 所以不破坏风险序 */";\n`;
  const scope = extractCommentScope(injected);
  assert.ok(
    !scope.includes("/* 所以不破坏风险序 */"),
    "字符串字面量里的块注释定界符不得被当成注释收进作用域",
  );
  assertNoDeniedClaim(scope, "（字符串字面量里的 /* */ 不得触发负向断言）");
});

test("注释作用域只收真注释：模板字符串 / 正则字面量里的定界符不算注释（R290-L1）", () => {
  const injected = [
    source,
    "const __probe1 = `/* 所以不破坏风险序 */`;",
    "const __probe2 = /\\/\\*/;",
    "const __probe3 = \"// 所以不破坏风险序\";",
    "",
  ].join("\n");
  const scope = extractCommentScope(injected);
  assert.ok(
    !scope.includes("所以不破坏风险序"),
    "模板字符串 / 正则字面量 / 普通字符串里的定界符不得被当成注释收进作用域",
  );
  assertNoDeniedClaim(scope, "（模板字符串、正则字面量里的定界符不得触发负向断言）");
});

test("真实块注释仍被纳入注释作用域，形状断言不失效（R290-L1 双向）", () => {
  const injected = `${source}\n/* 组内按风险降序 */\n`;
  const scope = extractCommentScope(injected);
  assert.ok(
    scope.includes("组内按风险降序"),
    "真实块注释必须仍被纳入注释作用域（收窄不得丢掉对真实注释的覆盖）",
  );
  assert.throws(
    () => assertRiskOrderQualified(scope),
    /必须限定在默认排序/,
    "无限定词的真实块注释必须仍被形状断言抓住",
  );
});

test("真实注释里的否定措辞仍被抓，正确措辞仍不误伤（R290-L1 双向）", () => {
  const denied = extractCommentScope(`${source}\n// 所以不破坏风险序\n`);
  assert.ok(
    DENIED_CLAIM_RE.test(denied),
    "真实注释里的否定措辞必须仍被负向断言抓住（收窄不得削弱负向断言）",
  );

  const correct = extractCommentScope(`${source}\n// 组内不破坏风险序（组间不保证）\n`);
  assertNoDeniedClaim(correct, "（正确措辞不得误伤）");
});

test("真实文件的注释覆盖与旧实现逐条一致（覆盖不变的真相等断言）", () => {
  const fromRegex = commentTextsByRegex(source);
  const fromAst = commentTextsByAst(source);
  assert.ok(
    fromRegex.length > 0,
    "旧实现必须能从真实文件里抽出注释，否则对拍没有意义",
  );
  // 只比集合不比顺序：新旧实现的产出顺序不同（旧实现先块后行），但覆盖必须一致。
  assert.deepEqual(
    [...fromAst].sort(),
    [...fromRegex].sort(),
    "真实文件上新旧实现抽出的注释集合必须逐条一致（新实现不得把覆盖收窄）",
  );
});

// ---- R296-H1（#300，High）：走查必须覆盖**标点 token**，否则守卫 fail open ----
//
// `ts.forEachChild` 只回调节点，不访问逗号 / 花括号 / 分号这类标点 token；而 trivia 只存在于
// 两个 token 之间，所以挂在逗号上的同行注释（参数后、对象字面量内、数组内、实参后……）
// 节点走查永远取不到。后果：旧实现会红的位置，上一版实现静默放行（fail open）。
// 下面把 #300 实测的 13 个语法位置逐个钉住：8 个 NEW-LOST 必须命中，3 个字面量位置必须不误报。

/**
 * #300 的 13 个语法位置。
 * `hit` = 必须被提取到的标记；`miss` = 必须**不**被提取到的标记（字符串 / 模板 / 正则误报面）。
 */
const COMMENT_POSITIONS = [
  {
    where: "参数后同一行（NEW-LOST）",
    src: "function f(a: number, /* POS_PARAM_AFTER */ b: number) { return a + b; }",
    hit: ["POS_PARAM_AFTER"],
    miss: [],
  },
  {
    where: "函数体最后一行（NEW-LOST）",
    src: "function f() { const x = 1; /* POS_BODY_LAST */ }",
    hit: ["POS_BODY_LAST"],
    miss: [],
  },
  {
    where: "对象字面量内、逗号后（NEW-LOST）",
    src: "const o = { a: 1, /* POS_OBJ_INNER */ b: 2 };",
    hit: ["POS_OBJ_INNER"],
    miss: [],
  },
  {
    where: "数组字面量内、逗号后（NEW-LOST）",
    src: "const a = [1, /* POS_ARR_INNER */ 2];",
    hit: ["POS_ARR_INNER"],
    miss: [],
  },
  {
    where: "调用实参后、逗号后（NEW-LOST）",
    src: "f(1, /* POS_ARG_AFTER */ 2);",
    hit: ["POS_ARG_AFTER"],
    miss: [],
  },
  {
    where: "类型标注前（NEW-LOST）",
    src: "function f(a: /* POS_TYPE_BEFORE */ number) { return a; }",
    hit: ["POS_TYPE_BEFORE"],
    miss: [],
  },
  {
    where: "块注释在参数后（NEW-LOST）",
    src: "function f(a: number, /* POS_BLOCK_PARAM */ b: string) { return b; }",
    hit: ["POS_BLOCK_PARAM"],
    miss: [],
  },
  {
    where: "块注释在对象字面量内（NEW-LOST）",
    src: "const o = { a: 1, /* POS_BLOCK_OBJ */ b: 2 };",
    hit: ["POS_BLOCK_OBJ"],
    miss: [],
  },
  {
    where: "独立行（顶层 / 函数内）",
    src: "// POS_TOP_LEVEL\nfunction f() { // POS_FN_INLINE\n  const x = 1;\n}",
    hit: ["POS_TOP_LEVEL", "POS_FN_INLINE"],
    miss: [],
  },
  {
    where: "字符串字面量里的块注释定界符",
    src: 'const s = "/* POS_STR_FP */";',
    hit: [],
    miss: ["POS_STR_FP"],
  },
  {
    where: "模板字符串里的行注释定界符",
    src: "const t = `// POS_TPL_FP`;",
    hit: [],
    miss: ["POS_TPL_FP"],
  },
  {
    where: "正则字面量里的块注释定界符",
    src: "const r = /[/*]POS_REGEX_FP/;",
    hit: [],
    miss: ["POS_REGEX_FP"],
  },
  {
    where: "正则字面量后跟同行注释",
    src: "const r = /x/; // POS_REGEX_AFTER",
    hit: ["POS_REGEX_AFTER"],
    miss: [],
  },
];

test("标点 token 处的注释也能被提取：#300 的 13 个语法位置（R296-H1）", () => {
  for (const { where, src, hit, miss } of COMMENT_POSITIONS) {
    const scope = extractCommentScope(src);
    for (const marker of hit) {
      assert.ok(
        scope.includes(marker),
        `${where}：该位置的注释必须被提取到（R296-H1：forEachChild 只回调节点，不会走到标点 token）：${marker}`,
      );
    }
    for (const marker of miss) {
      assert.ok(
        !scope.includes(marker),
        `${where}：字面量内部的定界符不得被当成注释收进作用域：${marker}`,
      );
    }
  }
});

// 孤儿位置：既没有节点承载，也没有「后面那个节点」可以借力，全靠 token 走查扫到。
const ORPHAN_COMMENT_SAMPLE = [
  "function outer() {",
  "  const x = 1;",
  "  /* ORPHAN_AFTER_LAST_STATEMENT */",
  "}",
  "function onlyComment() {",
  "  /* ORPHAN_ONLY_COMMENT_BLOCK */",
  "}",
  "class Box {",
  "  method() {}",
  "  /* ORPHAN_BEFORE_CLASS_BRACE */",
  "}",
  "const table = {",
  "  cell: 1,",
  "  /* ORPHAN_INSIDE_OBJECT_LITERAL */",
  "};",
  "if (flag) {",
  "  run();",
  "}",
  "/* ORPHAN_BEFORE_ELSE */",
  "else {",
  "  stop();",
  "}",
  'const literal = "/* ORPHAN_STR_FP */";',
  "",
].join("\n");

test("孤儿位置的注释也能被提取：块末尾 / 独占块 / class 收尾 / 对象字面量内 / else 之前（R296-H1）", () => {
  const scope = extractCommentScope(ORPHAN_COMMENT_SAMPLE);
  for (const marker of [
    "ORPHAN_AFTER_LAST_STATEMENT",
    "ORPHAN_ONLY_COMMENT_BLOCK",
    "ORPHAN_BEFORE_CLASS_BRACE",
    "ORPHAN_INSIDE_OBJECT_LITERAL",
    "ORPHAN_BEFORE_ELSE",
  ]) {
    assert.ok(
      scope.includes(marker),
      `孤儿位置的注释必须被提取到（AST trivia 不该漏掉没有节点承载的注释）：${marker}`,
    );
  }
  // 补覆盖不得把字符串字面量里的定界符带回来。
  assert.ok(
    !scope.includes("ORPHAN_STR_FP"),
    "补孤儿位置的 token 走查不得把字符串字面量里的块注释定界符当成注释",
  );
});

test("同行尾随注释仍在作用域内（getTrailingCommentRanges 分支可被变异检测）", () => {
  const injected = `${source}\nconst list = map.get(key); // 所以不破坏风险序\n`;
  const scope = extractCommentScope(injected);
  assert.ok(
    DENIED_CLAIM_RE.test(scope),
    "同一行尾随注释必须进入作用域（删掉 getTrailingCommentRanges 分支这里就该红）",
  );
  assert.throws(
    () => assertNoDeniedClaim(scope),
    /不得再出现/,
    "同行尾随注释里的否定措辞必须被负向断言抓住",
  );
});

test("被否定的措辞写在标点 token 处仍会让守卫变红，写在字符串字面量里不会（R296-H1 端到端）", () => {
  const denied = "所以不破坏风险序";
  /** 在真实源码里按锚点注入：锚点必须存在，否则说明真实文件变了、用例失去意义。 */
  const inject = (anchor, replacement, label) => {
    assert.ok(
      source.includes(anchor),
      `注入锚点必须存在（${label}）：${JSON.stringify(anchor)}`,
    );
    return source.replace(anchor, replacement);
  };

  // 旧实现会红、上一版 #296 实现在这三处会静默放行的位置。
  const injections = [
    [
      "参数后（参数列表逗号后）",
      inject(
        "  items: readonly ScrapeProposalItem[],\n",
        `  items: readonly ScrapeProposalItem[], /* ${denied} */\n`,
        "参数后",
      ),
    ],
    [
      "函数体最后一行",
      inject(
        "  }));\n}",
        `  }));\n  // ${denied}\n}`,
        "函数体末尾",
      ),
    ],
    [
      "对象字面量内（逗号后）",
      inject("    key,\n", `    key, /* ${denied} */\n`, "对象字面量内"),
    ],
  ];
  for (const [where, injected] of injections) {
    const scope = extractCommentScope(injected);
    assert.ok(
      DENIED_CLAIM_RE.test(scope),
      `${where}：注入的被否定措辞必须进入注释作用域（R296-H1：标点 token 处不得漏检）`,
    );
    assert.throws(
      () => assertNoDeniedClaim(scope),
      /不得再出现/,
      `${where}：守卫必须变红，不得 fail open`,
    );
  }

  // 反向：同样的措辞写在字符串字面量里不得误报。
  const inString = `${source}\nconst __guardProbe = "/* ${denied} */";\n`;
  assertNoDeniedClaim(
    extractCommentScope(inString),
    "（字符串字面量里的措辞不得触发负向断言）",
  );
});
