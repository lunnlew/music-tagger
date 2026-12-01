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
//   里的 `/* */`、`//` 一律不算注释，真注释一条不少。
//   双向保证：真实文件上抽到的注释集合与旧实现**逐条一致**（下方回归测试守着这条），
//   即真实注释的覆盖不变、误报面更小。

const source = readFileSync(
  new URL("../src/features/review/groupProposals.ts", import.meta.url),
  "utf8",
);

/**
 * 提取源码里的**全部注释文本**（块注释 + 行注释）：负向断言与形状断言的作用域。
 *
 * 用 TypeScript AST 的 comment trivia 定位注释，因此只有**真注释**会被收进来：
 * 字符串字面量、模板字符串、正则字面量里的块注释定界符、行注释定界符都不是注释。
 * （旧实现里块注释取自原始源码，行注释取自剥过字符串的副本；两者对真注释的覆盖一致，
 * 但前者会把字符串里的块注释定界符当成注释。）
 *
 * @param {string} src 源码文本
 * @returns {string} 注释文本，按出现顺序以换行连接
 */
function extractCommentScope(src) {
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
  const visit = (node) => {
    for (const r of ts.getLeadingCommentRanges(src, node.getFullStart()) ?? []) {
      add(r.pos, r.end);
    }
    for (const r of ts.getTrailingCommentRanges(src, node.getEnd()) ?? []) {
      add(r.pos, r.end);
    }
    ts.forEachChild(node, visit);
  };
  visit(sf);
  // 结尾处的注释不属于任何节点（EOF 之前），单独兜底。
  for (const r of ts.getLeadingCommentRanges(src, sf.getEnd()) ?? []) {
    add(r.pos, r.end);
  }
  return [...ranges.values()]
    .sort((a, b) => a.pos - b.pos)
    .map(({ pos, end }) => {
      const text = src.slice(pos, end);
      // 行注释去掉 `//` 前缀（与旧实现口径一致）；块注释保留 `/* */` 原样。
      return text.startsWith("//") ? text.slice(2) : text;
    })
    .join("\n");
}

/** 全部注释文本（JSDoc 块 + 行注释）：负向断言与形状断言的作用域，排除代码字符串。 */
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

test("真实文件的全部注释仍在作用域内（收窄不得丢覆盖）", () => {
  for (const phrase of [
    "复刻 Object.entries 的属性枚举顺序",
    "#11 复核队列专辑聚合",
    "现代运行时沿用原生 Object.groupBy",
    "旧 WebView（WKWebView / WebKitGTK）缺少 ES2024 的 Object.groupBy",
    "用 Map 回退，键首次插入顺序与非整数键的原生顺序一致",
    "Object.entries 会把整数样式键提到前面按数值升序排列",
  ]) {
    assert.ok(
      commentScope.includes(phrase),
      `真实注释必须仍在注释作用域内：${phrase}`,
    );
  }
});
