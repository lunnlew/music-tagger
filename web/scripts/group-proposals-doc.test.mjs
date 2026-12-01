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
//   覆盖方向：下方用例只锁**一个**方向——旧实现能抽到的注释，新实现不得漏掉任何一条
//   （「覆盖不得收窄」）。**不是**「新旧实现注释集合相等」：旧实现另有已知**过收**面（字符串 /
//   模板字面量里的块注释定界符会被当成注释收进来），一般情况下是**旧 ⊇ 新**。今日这份真实
//   文件实测两者**相等**（当前 6 条注释逐条一致），但那是**实测值**、不是被守住的不变量——
//   用例专门钉死了「一旦源码里出现字面量定界符，两者就不相等」（见 R296-L2 那条用例）。
//   新实现的覆盖范围 = 节点级 + token 级 trivia（挂在标点 token 上的同行注释也在其中，
//   R296-H1），所以它的**误报面比旧实现小**。
//
// R315（#315）—— 守卫自身的三处精度残留（都只影响本测试守卫，不影响生产代码）：
//   L1 oracle 的行注释过收：旧抹除正则不含 `\n`，多行模板字面量原样留存，其文本段里独占一行的
//      `//` 被 oracle 当成真注释 → 覆盖用例误红（方向是过严，不是 fail open）。现在行注释扫在
//      **字面量段抹成等长空白**的副本上（maskLiterals），并带回真实 `pos` 与块注释一起过同一套
//      区间过滤（oracleCommentTexts）。
//   L2 13 位置表的 #9 标注不准：`POS_TOP_LEVEL` 旧走查（forEachChild）能收，`POS_FN_INLINE`
//      （挂在 `{` 之后）收不到 → #9 是**部分** NEW-LOST；整行 both-hit 的只有 #13。
//   L3 骨架自检只抹块注释：只差 `//` 标记的重复位置骨架仍不同，自检抓不到；现在行注释也抹。

const source = readFileSync(
  new URL("../src/features/review/groupProposals.ts", import.meta.url),
  "utf8",
);

/**
 * 旧实现（#296 之前）的注释提取：**只作测试对照 oracle**，不是生产口径。
 * 本次改造要守住的不变量是「新实现的注释覆盖不比旧实现窄」，所以把旧实现原样留下来对拍。
 *
 * 它自身有已知**过收**面：块注释取自未剥字符串的原始源码，所以字符串 / 模板字符串里的
 * 块注释定界符会被当成块注释收进来——那正是 #294 / R290-L1 要修的。对拍时必须先把这一面
 * 剔掉（见 literalSpansOf + oracleCommentTexts），否则会把「新实现更精确」误判成「覆盖收窄」。
 *
 * 行注释也有同源的过收面（#315 L1）：旧的抹除正则 `(['"\`])(?:\\.|(?!\1)[^\\\r\n])*\1`
 * **不含换行**，多行模板字面量原样留存，其文本段里独占一行的 `//` 会被当成真注释收进来。
 * 所以行注释不再直接扫源码副本，而是扫 `maskLiterals(src)`——字面量文本段被抹成**等长空白**、
 * 换行保留——这样带回来的 `pos` 是原始源码里的真实位置，可与块注释走**同一套**区间过滤。
 *
 * @param {string} src 源码文本
 * @returns {Array<{ pos: number, text: string }>} 注释条目，块注释在前、行注释在后；
 *   `pos` 一律指回原始源码（行注释指向 `//` 的起点）
 */
function commentsByRegex(src) {
  const masked = maskLiterals(src);
  const blockComments = [...src.matchAll(/\/\*[\s\S]*?\*\//g)].map((m) => ({
    pos: m.index,
    text: m[0],
  }));
  /** @type {Array<{ pos: number, text: string }>} */
  const lineComments = [];
  let offset = 0;
  for (const line of masked.split("\n")) {
    // 与旧实现同一口径：取行内第一个「前面不是冒号」的 `//`（避开 `http://`），文本不含前缀。
    const m = line.match(/(^|[^:])\/\/(.*)$/);
    if (m) lineComments.push({ pos: offset + m.index + m[1].length, text: m[2] });
    offset += line.length + 1;
  }
  return [...blockComments, ...lineComments];
}

/**
 * 源码里「字面量文本」的区间：字符串、正则字面量，以及模板字符串的**文本段**
 * （`${}` 里是代码不是字面量文本，故只取 TemplateHead / TemplateMiddle / TemplateTail）。
 * @param {string} src 源码文本
 * @returns {Array<[number, number]>} [start, end) 区间
 */
function literalSpansOf(src) {
  const sf = ts.createSourceFile(
    "groupProposals.ts",
    src,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  /** @type {Array<[number, number]>} */
  const spans = [];
  const visit = (node) => {
    if (
      ts.isStringLiteral(node) ||
      ts.isNoSubstitutionTemplateLiteral(node) ||
      ts.isRegularExpressionLiteral(node)
    ) {
      spans.push([node.getStart(), node.getEnd()]);
    } else if (ts.isTemplateExpression(node)) {
      spans.push([node.head.getStart(), node.head.getEnd()]);
      for (const span of node.templateSpans) {
        spans.push([span.literal.getStart(), span.literal.getEnd()]);
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(sf);
  return spans;
}

/**
 * 把源码里的**字面量文本段**（字符串 / 正则 / 模板文本，见 literalSpansOf）抹成**等长空白**，
 * 换行保留：长度与行结构都与原源码逐字对齐，抹完后按行找到的 `//` 能一一对应回原始 `pos`。
 * 用于 oracle 的行注释扫描，消掉「多行模板字面量里的 `//` 被当成真注释」这一过收面（#315 L1）。
 * @param {string} src 源码文本
 * @returns {string} 抹掉字面量文本后的副本（与 `src` 等长）
 */
function maskLiterals(src) {
  // literalSpansOf 本来就返回新数组，无需再浅拷贝（#337）；toSorted 同样不改原数组。
  const spans = literalSpansOf(src).toSorted((a, b) => a[0] - b[0]);
  let masked = "";
  let cursor = 0;
  for (const [start, end] of spans) {
    if (start < cursor) continue; // 区间本不重叠；万一嵌套也只抹一次，保持 cursor 单调
    masked +=
      src.slice(cursor, start) + src.slice(start, end).replace(/[^\r\n]/g, " ");
    cursor = end;
  }
  return masked + src.slice(cursor);
}

/**
 * oracle 抽到的注释文本，**已剔除它的已知过收面**：起点落在字面量文本区间内的注释只可能是
 * oracle 的误报（真实注释不会出现在字面量内部）。
 *
 * 块注释与行注释现在都带真实 `pos`，走同一条过滤（#315 L1）：行注释虽已扫在抹过字面量的副本上
 * （正常情况下不可能落在区间内），仍统一过一遍，避免日后改扫描方式时又出现一条不受过滤的支路。
 * @param {string} src 源码文本
 * @returns {string[]} 注释文本
 */
function oracleCommentTexts(src) {
  const spans = literalSpansOf(src);
  return commentsByRegex(src)
    .filter(
      ({ pos }) => !spans.some(([start, end]) => pos >= start && pos < end),
    )
    .map(({ text }) => text);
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
 * 在 AST 里定位 `groupProposals` 的**声明节点**（不再用正则扫源码）。
 * 认两种声明形式：function 声明与 const 变量声明（两种都认，避免重构声明形式就误报
 * 「JSDoc 丢了」）；同名声明有多个时优先取**导出**的那个（与旧实现的
 * 「export function / export const groupProposals」口径一致）。
 *
 * 为什么不用正则：`src.match(/export\s+(?:function|const)\s+groupProposals/)` 扫的是
 * **原始源码**，源码里一旦出现形如 "export function groupProposals" 的**字符串字面量**
 * （注释里举例、测试里拼字符串都可能引入），正则命中的就是字面量而不是真正的声明，
 * 后面按 `declIndex` 切的注释范围整个错位（R296-L1）。
 *
 * @param {string} src 源码文本
 * @returns {ts.Node | null} 声明节点；找不到返回 null
 */
function findGroupProposalsDecl(src) {
  const sf = ts.createSourceFile(
    "groupProposals.ts",
    src,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  /** @type {ts.Node[]} */
  const candidates = [];
  const visit = (node) => {
    if (ts.isFunctionDeclaration(node) && node.name?.text === "groupProposals") {
      candidates.push(node);
    } else if (ts.isVariableStatement(node)) {
      for (const decl of node.declarationList.declarations) {
        if (ts.isIdentifier(decl.name) && decl.name.text === "groupProposals") {
          // 取 VariableStatement（而不是 VariableDeclaration）：它才含 `export` 修饰符，
          // 它的前导 trivia 才覆盖得到声明前的 JSDoc。
          candidates.push(node);
          break;
        }
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(sf);
  const exported = candidates.find((node) =>
    node.modifiers?.some((m) => m.kind === ts.SyntaxKind.ExportKeyword),
  );
  return exported ?? candidates[0] ?? null;
}

/**
 * 声明节点**紧邻的前导 JSDoc**：取自 AST 的 comment trivia。
 *
 * 只认声明节点 leading trivia 里**最后一个**以 `/**` 开头的注释块——整块 JSDoc 是
 * **一个** comment range，所以 JSDoc 正文里出现定界符（例如注释里讲解定界符本身）也不会
 * 把它从中间切开；而字符串 / 模板字面量里的定界符根本不是 trivia，压根切不到。
 *
 * @param {string} src 源码文本
 * @param {ts.Node} decl 声明节点
 * @returns {string} JSDoc 原文（含块注释定界符）；没有则空串
 */
function leadingJsDocOf(src, decl) {
  const ranges = ts.getLeadingCommentRanges(src, decl.getFullStart()) ?? [];
  const jsdoc = [...ranges]
    .reverse()
    .find((range) => src.startsWith("/**", range.pos));
  return jsdoc ? src.slice(jsdoc.pos, jsdoc.end) : "";
}

/**
 * groupProposals 声明前紧邻的那段 JSDoc 注释：正面断言的作用域。
 * 声明与 JSDoc 都从 **AST trivia** 取（R296-L1），不再用 `lastIndexOf` 切原始源码。
 * @param {string} src 源码文本
 * @returns {string} JSDoc 原文（含块注释定界符）；找不到则空串
 */
function groupDocOf(src) {
  const decl = findGroupProposalsDecl(src);
  return decl ? leadingJsDocOf(src, decl) : "";
}

/** 真实文件的 groupProposals JSDoc：正面断言的作用域。 */
const groupDoc = groupDocOf(source);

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

// ---- R296-L3：主负向断言 helper 必须能被「会触发」的输入验证 ----
//
// `assertNoDeniedClaim` 是守卫的**主负向断言**。若它被改成永远不抛（例如把
// `!DENIED_CLAIM_RE.test(scope)` 换成 `true`），守卫就静默失效（fail open）：注释里写回
// 被 #154 裁决否定的措辞也照样全绿。下面这条自检把 helper 的契约钉死——**违规作用域必须抛错**，
// 与既有的 `assert.throws(() => assertRiskOrderQualified(scope), ...)` 同一模式。
test("主负向断言 helper 在违规作用域上必须抛错（守卫不得被一行改动静默关闭）（R296-L3）", () => {
  assert.throws(
    () => assertNoDeniedClaim("// 所以不破坏风险序"),
    /不得再出现/,
    "违规作用域必须让主负向断言抛错（把 `!DENIED_CLAIM_RE.test(scope)` 换成 true 这里就该红）",
  );
});

// ---- R296-L1：groupDoc 必须从 AST trivia 取，不能用 lastIndexOf 切原始源码 ----
//
// 旧实现从**原始源码**裸取：`source.match(/export\s+(?:function|const)\s+groupProposals/)`
// 定位声明，再用 `source.lastIndexOf("/**", declIndex)` + `lastIndexOf("*/", declIndex)` 切
// JSDoc。两个定位都禁不起「源码里出现字面量」：
//   (a) 源码里出现形如 "export function groupProposals" 的**字符串字面量** → 正则命中的是
//       字面量，不是真正的声明；
//   (b) 源码里出现含 `/**` 的字面量（或 JSDoc 正文里出现 `/**`）→ lastIndexOf 切错范围。
// 后果都一样：**切出来的不是真正的 JSDoc** → 正面断言误红，而真正的 JSDoc 根本没被检查。
//
// 下面三个合成源码各钉一种「切错」形态：都必须由 AST 定位取到**完整**的 JSDoc。

/** 合成场景 A：字符串字面量里出现「export function groupProposals」→ 旧的正则定位会命中字面量。 */
const SYNTHETIC_DECL_IN_LITERAL = [
  'const __probe = "export function groupProposals";',
  "/**",
  " * 真实 JSDoc：分组优先，跨组不保证严格全局风险序。",
  " */",
  "export function groupProposals(items) {",
  "  return items;",
  "}",
  "",
].join("\n");

/** 合成场景 B：JSDoc 正文里出现 `/**` → 旧的 lastIndexOf 会从正文中间开始切。 */
const SYNTHETIC_DELIMITER_IN_JSDOC = [
  "/**",
  " * 真实 JSDoc：分组优先，跨组不保证严格全局风险序。",
  " * 提示：注释里若出现 /** 这种定界符，不能被当成 JSDoc 的起点。",
  " */",
  "export function groupProposals(items) {",
  "  return items;",
  "}",
  "",
].join("\n");

/**
 * 合成场景 C：JSDoc 与声明之间夹着含 `/**` 的字符串字面量。
 * 注意：这种写法下 **JSDoc 已经不再挂在声明上**（AST 上它属于中间那条语句），所以
 * groupDoc 应当是空串——但**绝不能**是字面量里那截定界符。
 */
const SYNTHETIC_LITERAL_BETWEEN = [
  "/**",
  " * 真实 JSDoc：分组优先，跨组不保证严格全局风险序。",
  " */",
  'const __probe = "/** 字面量里的定界符 */";',
  "export function groupProposals(items) {",
  "  return items;",
  "}",
  "",
].join("\n");

test("groupDoc 从 AST trivia 取：字面量里的假声明 / 字面量里的定界符都切不错 JSDoc（R296-L1）", () => {
  // 场景 A：声明定位不能被字面量里的同名文本带偏。
  const docA = groupDocOf(SYNTHETIC_DECL_IN_LITERAL);
  assert.ok(
    docA.includes("分组优先") && docA.includes("跨组不保证严格全局风险序"),
    "声明必须由 AST 节点定位：字符串字面量里的「export function groupProposals」不得带偏定位",
  );
  // 场景 B：JSDoc 必须整块取到，不能从正文中间的 `/**` 处切开。
  const docB = groupDocOf(SYNTHETIC_DELIMITER_IN_JSDOC);
  assert.ok(
    docB.startsWith("/**") && docB.endsWith("*/"),
    "JSDoc 必须整块取到（首尾就是 /** 与 */）",
  );
  assert.ok(
    docB.includes("真实 JSDoc：分组优先"),
    "JSDoc 正文里的 `/**` 不得把切分起点带偏：整块 JSDoc 都必须被检查",
  );
  assert.ok(
    docB.includes("提示：注释里若出现 /** 这种定界符"),
    "JSDoc 正文里的 `/**` 不得把切分终点带偏：整块 JSDoc 都必须被检查",
  );
  // 场景 C：字面量里的定界符绝不能被当成 JSDoc 切进来。
  const docC = groupDocOf(SYNTHETIC_LITERAL_BETWEEN);
  assert.ok(
    !docC.includes("字面量里的定界符"),
    "字符串字面量里的 `/**` 与 `*/` 不是注释，绝不能被切进 groupDoc",
  );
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

test("真实文件的注释覆盖不得比旧实现窄（旧实现能看到的新实现都必须能看到）", () => {
  const fromRegex = oracleCommentTexts(source);
  const fromAst = commentTextsByAst(source);
  assert.ok(
    fromRegex.length > 0,
    "旧实现必须能从真实文件里抽出注释，否则对拍没有意义",
  );
  // 只做**子集**断言（old ⊆ new），不做相等断言：
  //   - 要守的不变量是「覆盖不得收窄」（R296-H1 正是收窄）；
  //   - oracle 有已知**过收**面，相等断言会把「新实现更精确」误判成失败，方向反了；
  //   - 反方向（新实现比旧实现多）正是改进，不该报错。
  // 多重集合包含：同一条注释重复出现时也要数够。
  const remaining = new Map();
  for (const text of fromAst) remaining.set(text, (remaining.get(text) ?? 0) + 1);
  const missing = [];
  for (const text of fromRegex) {
    const left = remaining.get(text) ?? 0;
    if (left === 0) missing.push(text);
    else remaining.set(text, left - 1);
  }
  assert.deepEqual(
    missing,
    [],
    "旧实现能抽到的注释，新实现不得漏掉任何一条（覆盖不得收窄）",
  );
});

test("oracle 的已知过收不会让「覆盖不得收窄」误报（R296-L2）", () => {
  // 真实文件里一旦出现含块注释定界符的**字符串 / 模板字符串**（正是 #294 / R290-L1 描述的
  // 形态），oracle 会多收一条、而 AST 实现是对的。这里锁死这个方向：那种情况下覆盖断言
  // 必须**仍然成立**（不能因为新实现更精确就报「覆盖收窄」）。
  const probes = [
    'const __probe = "/* R296_L2_PROBE */";',
    "const __probe = `/* R296_L2_PROBE */`;",
  ];
  for (const probe of probes) {
    const injected = `${source}\n${probe}\n`;
    // 前提：oracle 确实会过收（否则这条用例失去意义）。
    assert.ok(
      commentsByRegex(injected).some(({ text }) => text.includes("R296_L2_PROBE")),
      `oracle 应当把字面量里的定界符当成注释收进来（本用例的前提）：${probe}`,
    );
    // AST 实现不得过收。
    assert.ok(
      !commentTextsByAst(injected).some((text) => text.includes("R296_L2_PROBE")),
      `AST 实现不得把字面量里的定界符当成注释：${probe}`,
    );
    // 剔除 oracle 的过收面后，子集断言必须仍然成立。
    const fromAst = new Set(commentTextsByAst(injected));
    assert.deepEqual(
      oracleCommentTexts(injected).filter((text) => !fromAst.has(text)),
      [],
      `剔除 oracle 的已知过收面后，覆盖不得收窄：${probe}`,
    );
  }
});

// ---- R296-H1（#300，High）：走查必须覆盖**标点 token**，否则守卫 fail open ----
//
// `ts.forEachChild` 只回调节点，不访问逗号 / 花括号 / 分号这类标点 token；而 trivia 只存在于
// 两个 token 之间，所以挂在逗号上的同行注释（参数后、对象字面量内、数组内、实参后……）
// 节点走查永远取不到。后果：旧实现会红的位置，上一版实现静默放行（fail open）。
// 下面把 13 个**两两不同**的语法位置逐个钉住：8 个 NEW-LOST 必须命中、3 个字面量位置必须不误报、
// 1 个旧新都命中的位置（#13）必须继续命中，外加 1 个**部分** NEW-LOST 的位置（#9：顶层那半
// 旧走查能收、函数内那半收不到）也必须继续命中（#300 表格里那 2 条重复项已换掉，见
// COMMENT_POSITIONS 注释）。

/**
 * 13 个**两两不同**的语法位置。
 * 说明：#300 的原始表格里「参数后同一行 / 块注释在参数后」与「对象字面量内 / 块注释在对象字面量内」
 * 两对其实是同一个位置（后者源码逐字相同），故换成另外两个实测 NEW-LOST 的位置：
 * 类型联合的 `|` 之后、switch 的 case 冒号后。现在 13 条两两不同（#315 L2 修正标注）：
 *   8 个 NEW-LOST + 3 个字面量负向 + 1 个 both-hit(#13) + 1 个**部分** NEW-LOST(#9)。
 * ⚠️ #9 不是 both-hit：「独立行」的顶层那半（POS_TOP_LEVEL）是函数节点的 leading trivia，
 * 旧走查（forEachChild）能收；函数内那半（POS_FN_INLINE，挂在 `{` 之后）只有 token 走查能收。
 * 整行 both-hit 的只有 #13（正则字面量后跟同行注释）。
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
    // 注释必须**独占一行**：写成 `function f() { const x = 1; /* c */ }` 的话它与语句同行，
    // 旧走查的 trailing 探针本来就能收，就不是 NEW-LOST 了。
    where: "函数体最后一行（NEW-LOST）",
    src: "function f() {\n  const x = 1;\n  /* POS_BODY_LAST */\n}",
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
    where: "类型联合的 | 之后（NEW-LOST）",
    src: "type T = A | /* POS_UNION_AFTER */ B;",
    hit: ["POS_UNION_AFTER"],
    miss: [],
  },
  {
    where: "switch 的 case 冒号后（NEW-LOST）",
    src: "switch (x) { case 1: /* POS_CASE_AFTER */ break; }",
    hit: ["POS_CASE_AFTER"],
    miss: [],
  },
  {
    // 部分 NEW-LOST（#315 L2）：顶层那半是函数节点的 leading trivia，旧走查（forEachChild）能收
    // → both-hit；函数内那半挂在 `{` 之后，只有 token 走查能收 → NEW-LOST。整行不是 both-hit。
    where: "独立行（顶层 both-hit / 函数内 NEW-LOST）",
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

test("标点 token 处的注释也能被提取：13 个互不相同的语法位置（R296-H1）", () => {
  // 先自检「宣称的数字」与数据一致：R296-H1（漏检）与 R296-L1（13 条里有 2 条重复）是同一类
  // 错误——宣称的覆盖面比实际大。所以把条目数、位置名唯一性、源码骨架唯一性都钉进用例里。
  assert.equal(
    COMMENT_POSITIONS.length,
    13,
    "用例名宣称 13 个语法位置，COMMENT_POSITIONS 的条目数必须与之一致",
  );
  assert.equal(
    new Set(COMMENT_POSITIONS.map(({ where }) => where)).size,
    13,
    "每个语法位置只能出现一次（位置名不得重复）",
  );
  // 注释内容（块 + 行）与空白都抹平后再比：只差 `//` 标记的重复位置骨架也必须相同，
  // 否则自检只是「注释名字不同」的重复检查（#315 L3）。
  const skeleton = (src) =>
    src
      .replace(/\/\*[^*]*\*\//g, "/*C*/")
      .replace(/\/\/[^\n]*/g, "//C")
      .replace(/\s+/g, " ");
  assert.equal(
    new Set(COMMENT_POSITIONS.map(({ src }) => skeleton(src))).size,
    13,
    "每个位置的源码骨架（抹掉注释内容与空白）不得逐字重复",
  );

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

// ---- R332-F1：自检不得只钉**一条路径**（负向正则的宽度 / 分支，JSDoc 的 `/**`，声明定位的导出优先） ----
//
// 上面 R296-L3 只钉了「`所以` + 零间隙」这一条路径。于是下面四种把正则 / 定位**静默收窄**的
// 一行改动都能让本文件全绿（改前实测 14/14 pass）：
//   1) `DENIED_CLAIM_RE` 的 `{0,12}` → `{0,0}`（宽度归零）；
//   2) `(所以|因此|故)` → `(所以)`（砍掉两个连接词分支）；
//   3) `leadingJsDocOf` 的 `src.startsWith("/**", range.pos)` → `src.startsWith("/*", …)`
//      （把普通块注释也当成 JSDoc）；
//   4) `findGroupProposalsDecl` 的 `exported ?? candidates[0]` → `candidates[0]`
//      （丢掉「导出优先」）。
// 下面逐条钉**边界**（不是多测几个正常输入）：刚好在上限内 vs 刚好越界一格、每个连接词分支、
// `/*` 与 `/**` 的可区分形态、导出声明排在非导出同名声明**之后**的形态。

/**
 * `DENIED_CLAIM_RE` 的间隙上限（**硬编码**，不从正则里推）。
 * 正则字面量是 `/(所以|因此|故)[^。；\n]{0,12}不破坏风险序/` → 上限 = 12。
 * ⚠️ 故意不从 `DENIED_CLAIM_RE.source` 解析这个数字：那样 `{0,12}` 被改成 `{0,0}` 后
 * 用例会跟着变，自检就失去意义了（正是 R332-F1 要堵的那类静默收窄）。
 */
const DENIED_CLAIM_MAX_GAP = 12;
/** 间隙填充字符：不得落在正则排除类「。」「；」换行内。 */
const GAP_FILLER = "0123456789ABCDEF";

test("主负向断言的宽度边界：间隙 = 上限必须抛错，上限 + 1 必须不抛错（R332-F1）", () => {
  const gapAtLimit = GAP_FILLER.slice(0, DENIED_CLAIM_MAX_GAP);
  const gapOverLimit = GAP_FILLER.slice(0, DENIED_CLAIM_MAX_GAP + 1);
  // 前提自检：两个作用域确实只差一格，且填充字符不触发正则的排除类。
  assert.equal(
    gapOverLimit.length,
    gapAtLimit.length + 1,
    "两个间隙必须只差一个字符，否则这条用例钉不住边界",
  );
  assert.ok(
    !/[。；\n]/.test(gapAtLimit + gapOverLimit),
    "间隙填充不得包含正则排除类字符（。；换行）",
  );

  // 边界内：必须命中。`{0,12}`→`{0,0}` 这类收窄会让这里红（收窄 = fail open）。
  assert.throws(
    () => assertNoDeniedClaim(`所以${gapAtLimit}不破坏风险序`),
    /不得再出现/,
    `间隙 = ${DENIED_CLAIM_MAX_GAP}（正则上限）必须仍算违规；把 {0,12} 收窄（例如 {0,0}）这里就该红`,
  );
  // 越界一格：不得命中。把上限放宽（例如 {0,13}）会让这里红（过度收严同样是口径漂移）。
  assert.doesNotThrow(
    () => assertNoDeniedClaim(`所以${gapOverLimit}不破坏风险序`),
    undefined,
    `间隙 = ${DENIED_CLAIM_MAX_GAP + 1}（超出正则上限）不得算违规；放宽上限这里就该红`,
  );
});

test("主负向断言覆盖全部连接词分支：因此 / 故 也必须抛错（R332-F1）", () => {
  for (const connective of ["所以", "因此", "故"]) {
    const scope = `${connective}不破坏风险序`;
    assert.ok(
      DENIED_CLAIM_RE.test(scope),
      `连接词「${connective}」必须仍被 DENIED_CLAIM_RE 命中；把 (所以|因此|故) 砍成 (所以) 这里就该红`,
    );
    assert.throws(
      () => assertNoDeniedClaim(scope),
      /不得再出现/,
      `连接词「${connective}」+ 被否定措辞必须让主负向断言抛错`,
    );
  }
});

// ---- R332-F1-3：只有 `/**` 才是 JSDoc；普通 `/*` 块注释与字面量里的 `/**` 都不得被切成 groupDoc ----
//
// `leadingJsDocOf` 用 `src.startsWith("/**", range.pos)` 判别 JSDoc。改成 `"/*"` 后，
// **普通块注释**也会被当成 JSDoc；R296-L1 的三个场景里真 JSDoc 本身就以 `/**` 开头，
// 所以那个一行改动全绿（实测）。这里补三种能区分的形态：
//   (a) 真 JSDoc 与声明之间夹一条 `/* ... */`（不是 JSDoc）→ 必须仍取前面的真 JSDoc；
//   (b) 声明前只有 `/* ... */`、没有任何 `/**` → groupDoc 必须是空串；
//   (c) 声明前是含 `/**` 的**字符串字面量** → 不是注释，groupDoc 必须是空串（不得从字面量中间切开）。

/** 合成场景 D：真 JSDoc 之后、声明之前夹一条普通块注释（不是 JSDoc）。 */
const SYNTHETIC_PLAIN_COMMENT_BEFORE_DECL = [
  "/**",
  " * 真实 JSDoc：分组优先，跨组不保证严格全局风险序。",
  " */",
  "/* 普通块注释：不是 JSDoc，不得被当成 groupProposals 的文档。 */",
  "export function groupProposals(items) {",
  "  return items;",
  "}",
  "",
].join("\n");

/** 合成场景 E：声明前只有普通块注释，没有 `/**` 开头的 JSDoc。 */
const SYNTHETIC_PLAIN_COMMENT_ONLY = [
  "/* 普通块注释：不是 JSDoc。 */",
  "export function groupProposals(items) {",
  "  return items;",
  "}",
  "",
].join("\n");

/** 合成场景 F：声明前是含 `/**` 的字符串字面量（不是注释）。 */
const SYNTHETIC_JSDOC_DELIM_IN_LITERAL = [
  'const __probe = "/** 字面量里的 JSDoc 定界符 */";',
  "export function groupProposals(items) {",
  "  return items;",
  "}",
  "",
].join("\n");

test("只有 `/**` 才算 JSDoc：普通块注释与字面量里的 `/**` 都不得被切成 groupDoc（R332-F1）", () => {
  // (a) 真 JSDoc 后面紧跟一条普通块注释：必须仍取真 JSDoc。
  const docA = groupDocOf(SYNTHETIC_PLAIN_COMMENT_BEFORE_DECL);
  assert.ok(
    docA.startsWith("/**") && docA.endsWith("*/"),
    "groupDoc 必须是一整块 JSDoc（/** … */）",
  );
  assert.ok(
    docA.includes("真实 JSDoc：分组优先"),
    "声明前紧邻的普通 /* */ 不得把真 JSDoc 挤掉（成块 trivia 里最后一个以 /** 开头的才是 JSDoc）",
  );
  assert.ok(
    !docA.includes("普通块注释"),
    '普通 /* */ 不是 JSDoc，不得被当成文档；把 startsWith("/**") 收窄成 "/*" 这里就该红',
  );

  // (b) 只有普通块注释：groupDoc 必须是空串。
  assert.equal(
    groupDocOf(SYNTHETIC_PLAIN_COMMENT_ONLY),
    "",
    '声明前只有普通 /* */、没有 /** 时 groupDoc 必须是空串；把 "/**" 放宽成 "/*" 这里就该红',
  );

  // (c) 含 `/**` 的字符串字面量不是注释：不得被切成 JSDoc。
  const docC = groupDocOf(SYNTHETIC_JSDOC_DELIM_IN_LITERAL);
  assert.equal(
    docC,
    "",
    "字符串字面量里的 `/**` 不是注释，groupDoc 必须是空串",
  );
  assert.ok(
    !docC.includes("字面量里的 JSDoc 定界符"),
    "不得从字符串字面量中间的 `/**` 处切开当成 JSDoc",
  );
});

// ---- R332-F1-4：同名声明有多个候选时，文档必须取自**导出**的那个 ----
//
// `findGroupProposalsDecl` 用 `exported ?? candidates[0]` 兜底。改成 `candidates[0]` 后，
// 「先有内部同名实现、后有导出声明」的源码会取错文档；R296-L1 的合成源码里都只有一个候选，
// 所以那个一行改动全绿（实测）。这里把非导出声明放在**前面**，并同时钉住兜底分支。

/** 合成场景 G：非导出的同名声明在前，导出声明在后。 */
const SYNTHETIC_EXPORTED_AFTER_INTERNAL = [
  "/**",
  " * 内部实现的 JSDoc：内部实现不得被当成 groupProposals 的文档。",
  " */",
  "function groupProposals(items) {",
  "  return items;",
  "}",
  "/**",
  " * 导出 JSDoc：分组优先，跨组不保证严格全局风险序。",
  " */",
  "export function groupProposals(items) {",
  "  return items;",
  "}",
  "",
].join("\n");

test("同名声明多个时 groupDoc 取导出那个，而不是 candidates[0]（R332-F1）", () => {
  const doc = groupDocOf(SYNTHETIC_EXPORTED_AFTER_INTERNAL);
  assert.ok(
    doc.includes("导出 JSDoc"),
    "groupDoc 必须取自导出声明（exported 优先），即使它排在非导出同名声明之后",
  );
  assert.ok(
    !doc.includes("内部实现的 JSDoc"),
    "非导出的同名声明排在前时不得被当成文档；exported ?? candidates[0] 退化成 candidates[0] 这里就该红",
  );

  // 兜底方向也钉住：没有任何导出声明时，仍要取唯一候选的 JSDoc（`?? candidates[0]` 不得被整体删掉）。
  const onlyInternal = [
    "/**",
    " * 唯一 JSDoc：分组优先，跨组不保证严格全局风险序。",
    " */",
    "function groupProposals(items) {",
    "  return items;",
    "}",
    "",
  ].join("\n");
  assert.ok(
    groupDocOf(onlyInternal).includes("唯一 JSDoc"),
    "没有导出声明时必须回退到唯一候选的 JSDoc（candidates[0] 兜底不得被删）",
  );
});
