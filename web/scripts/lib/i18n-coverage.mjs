/**
 * i18n 覆盖判定的共用实现（#610）。
 *
 * 为什么要抽出来：`check-i18n.mjs` 是**守卫脚本**，它发现问题；而「守卫本身有效」
 * 需要测试来证明——这两件事如果各写一份扫描逻辑，测试就成了对守卫的第二份实现，
 * 守卫有洞时测试照样绿。所以扫描 / 解析 / 判定都放在这里，守卫与测试 import 同一份。
 *
 * 三条判定都不碰 AST：`t("…")` 的键就是字符串字面量，正则足够且更稳
 * （AST 版会在 `t(` 换行、模板字符串、`as const` 等写法上分叉）。
 */

/**
 * 从一批源码文本里收集 `t("…")` 用到的键。
 *
 * 接受三种引号：双引号、单引号、无插值的模板字面量。仓库现写法全是双引号，
 * 但键的收集若只认一种引号，写法一变就会漏收——漏收 = 守卫漏放。
 *
 * @param {{ path: string, text: string }[]} sources 每项的 `path` 只用于报错定位
 * @returns {Map<string, string>} 键 → 首次出现的文件
 */
export function collectTranslateKeys(sources) {
  const used = new Map();
  for (const { path: file, text } of sources) {
    // 双引号 / 单引号 / 反引号（反引号只收不带 ${} 的纯字面量）
    const re = /\bt\(\s*(?:"((?:[^"\\]|\\.)*)"|'((?:[^'\\]|\\.)*)'|`([^`\\$]*)`)/g;
    let m;
    while ((m = re.exec(text))) {
      const body = m[1] ?? m[2] ?? m[3];
      if (body === undefined) continue;
      // 还原转义：源码写 `t("…\\n…")`、词典里是同一个键，但两边一个是字面体
      // 一个是真字符串。不还原就会把同一个键当成两条（实测差 3 条）。
      const key = decodeLiteral(body);
      if (!used.has(key)) used.set(key, file);
    }
  }
  return used;
}

/**
 * 把一个 JS/TS 字符串字面量的**字面体**（引号之间的原始文本）还原成真正的字符串。
 *
 * 词典里有历史损坏的条目（键里塞了 `\"`），正则解析出来的键带反斜杠，
 * 而运行时对象里是真正的引号 —— 两边对不上，守卫就会看错词典。
 * 这里用 JSON.parse 还原转义（`\"` → `"`、`\\` → `\`、`\n` → 换行），
 * 与 TS 编译器解析字符串字面量的规则一致。
 *
 * @param {string} body 字面体
 * @returns {string} 还原后的字符串
 */
export function decodeLiteral(body) {
  try {
    return JSON.parse(`"${body}"`);
  } catch {
    // 不是合法 JSON 转义（例如 `\'`）：退回到只处理引号与反斜杠
    return body.replace(/\\(["\\])/g, "$1");
  }
}

/**
 * 解析词典文件里的 `"键": "值"` 对。
 *
 * 词典是 `ts` 的普通对象字面量（含 `Object.assign(DICT, {…})` 追加块），
 * 值可能换行写到下一行，所以中间允许任意空白。
 *
 * @param {string} src 词典文件全文
 * @returns {Map<string, string>} 键 → 译文（同键重复时后者覆盖，与运行时的对象字面量一致）
 */
export function parseDictionary(src) {
  const out = new Map();
  const re = /"((?:[^"\\]|\\.)*)"\s*:\s*"((?:[^"\\]|\\.)*)"/g;
  let m;
  while ((m = re.exec(src))) out.set(decodeLiteral(m[1]), decodeLiteral(m[2]));
  return out;
}

/**
 * 字形级「简→繁」冲突表：zhconv 的**词级规则会放过**的单字。
 *
 * 为什么需要它（2026-12-07 第 3 轮验证的 B1）：
 * `zhconv("库里","zh-Hant")` 返回 `庫里`——`里` 在词表里被当成合法字，
 * 于是「整串定点」判定对它恒真，守卫看不见。可 `里` 在方位词位置就是 `裡` 的
 * 简体形（方向已验证：`zhconv("這裡","zh-Hans") === "这里"`、
 * `zhconv("庫裡","zh-Hans") === "库里"`）。同一批漏网的还有 `后`（`3 天后`）。
 *
 * 这一批字**已经实际躺进交付的词典**：本 PR 用 zhconv 批量生成的 7 条译文里
 * `庫里`/`表格里`/`隊列里`/`天后` 全在，而守卫当时 exit 0。
 * 所以判定不能只靠 zhconv，必须有这张逐字表兜底。
 *
 * 表只收「在**任何**语境下都该转」的字。有歧义的不收：
 *   - `杰`：zhconv 单字会转（杰→傑），但人名专名里常原样保留，逐字强转会把对的改错；
 *   - `台`：`台`/`臺` 依语境（`平台`→`平臺` 可，`台湾`→`臺灣` 可，但 `台` 也作量词）；
 *   - `只`：`只`/`隻`/`衹` 三分，词级规则基本够用。
 *
 * 维护约定：发现守卫放过一个字形级简体，就往这里加一条，
 * 并在 `i18n-coverage.test.mjs` 里补一条「这个字会被报出来」的用例
 * （防止表被清空或写错后静默失效）。
 */
export const HANS_CHARS_MISSED_BY_ZHCONV = new Map([
  ["里", "裡"], // 方位词：库里 → 庫裡、表格里 → 表格裡
  ["后", "後"], // 时间/顺序：3 天后 → 3 天後（「皇后」这类才用「后」）
]);

/**
 * 语境例外：这些词里的「里 / 后」**繁简同形**，报出来是假阳性（#638）。
 *
 * 为什么必须按词判、不能按字判：`里` 与 `后` 都是**语境相关**的字——
 * `公里`/`里程`/`里拉` 里的「里」和 `皇后`/`影后` 里的「后」在繁体里原样保留，
 * 而 `表格里`/`三天后` 里的同字必须转成 `裡`/`後`。按字判的结果是守卫**主动教人
 * 把对的字改错**：`公里` → `公裡`、`皇后` → `皇後`（实测 zhconv 对这些词是定点，
 * 也就是说「正确写法」恰恰会被报红）。
 *
 * 例外表按**词**列，且只在「该字这次出现落在例外词里」时才放过；
 * 同一条文本里若还有别的「里/后」不在例外词里，照样报（`公里 表格里` 仍要报）。
 *
 * `天后` **故意不在表里**：`三天后` 里含有「天后」子串，放行它会把
 * `3 天后`（必须报）一起放过。`天后宮`（皇后居所）才是例外。
 */
export const HANS_CHAR_CONTEXT_EXCEPTIONS = new Map([
  [
    "里",
    ["公里", "里程", "英里", "萬里", "千里", "鄰里", "故里", "里拉", "華里"],
  ],
  ["后", ["皇后", "太后", "影后", "歌后", "王后", "后妃", "天后宮", "后冠"]],
]);

/**
 * 例外词**右侧**允许紧跟的词头：只有这些才说明「后」其实是方位语义。
 *
 * 为什么需要（验证残余 3）：例外词是子串匹配，`國王后面` / `王后面` / `影后面`
 * 里「后」后面紧跟方位词「面」，语义是「…的后方」，那个「后」要转成「後」；
 * 子串匹配却把它当成 `王后` 这个整词放过，方位「後」被静默豁免。
 *
 * `后` 单独成词或句末（`皇后。`）右侧不是这些字 ⇒ 照旧豁免。
 */
const HOU_WORD_SUFFIX_STARTERS = ["面", "方", "边", "邊", "头", "頭", "身"];

/**
 * 「天后」是**条件例外**：`N 天后`（三天后 / 3 天后 / `{n} 天后` / `N 天后`）里的「后」
 * 是「後」，而 `天后` / `歌后` 里的「后」是皇后那个「后」，繁体原样保留。
 *
 * 判据：看「天」**紧邻的左侧**（`\s*$` 锚点），不看整段前缀 ——
 * 扫整段会把 `80 年代的天后`、`2003 年的天后` 里那个**独立词**误判成时长语义，
 * 报错文案就会写「天后→天後」，正是本单要消灭的「教人改错」那一类（验证残余 2）。
 *
 * 数量词既可能是数字（`3 `）、中文数字（`三`）、插值占位符（`{n}` / `%d`，
 * 见 i18n 的 `{n}` 约定），也可能是文字量词（`N ` / `數` / `若干`）——
 * 只认前两类会把这些写法里的「後」静默放过（验证残余 1）。
 *
 * 不能把「天后」整词放进例外表：`三天后` 里含有「天后」子串，
 * 整词放行会把必须转的「3 天后」一起放过（#638）。
 *
 * @param {string} text 全文
 * @param {number} index 「后」的下标
 * @returns {boolean} 该「后」是不是时长语义（要转）
 */
function isDurationTianHou(text, index) {
  const before = text.slice(0, Math.max(0, index - 1));
  // 数量词 + 空白，且必须**紧邻**「天」：`\s*$` 是承重的那一半，
  // 去掉它 `80 年代的天后` 就会被误判（变异实测：去掉后本组用例红）。
  return /(\d|[一二三四五六七八九十百千万萬两兩]|\{[a-zA-Z_$][\w$]*\}|%[ds]|[Nn]|數|数|若干)\s*$/.test(
    before,
  );
}

/**
 * 文本里第 `index` 个 `hans` 字，是不是落在某个语境例外词里。
 *
 * @param {string} text 全文
 * @param {string} hans 简体字
 * @param {number} index 该字在全文里的下标
 * @returns {boolean}
 */
function inExemptWord(text, hans, index) {
  for (const word of HANS_CHAR_CONTEXT_EXCEPTIONS.get(hans) ?? []) {
    for (let from = 0; ; ) {
      const at = text.indexOf(word, from);
      if (at < 0) break;
      if (index >= at && index < at + word.length) {
        // 「后」恰在例外词尾、且后面紧跟方位词头 ⇒ 同形异义（「…的后方/后面」），
        // 那个「后」要转「後」。子串匹配会把它当整词放过，方位「後」被静默豁免。
        if (
          hans === "后" &&
          index === at + word.length - 1 &&
          HOU_WORD_SUFFIX_STARTERS.includes(text.charAt(index + 1))
        ) {
          break;
        }
        return true;
      }
      from = at + 1;
    }
  }
  if (hans === "后" && text.startsWith("天后", index - 1)) {
    return !isDurationTianHou(text, index);
  }
  return false;
}

/**
 * 判一条译文里有没有 zhconv 抓不到的简体字形。
 *
 * 按**出现位置**判（#638）：同一个字在不同语境下该不该转是不一样的
 * （`公里` 的「里」不用转、`表格里` 的「里」要转）。
 *
 * @param {string} value 译文
 * @returns {{ char: string, shouldBe: string }[]} 命中的字与应有的繁体形
 */
export function residualSimplifiedChars(value) {
  const text = String(value);
  const hits = [];
  for (const [hans, hant] of HANS_CHARS_MISSED_BY_ZHCONV) {
    for (let i = text.indexOf(hans); i >= 0; i = text.indexOf(hans, i + 1)) {
      if (inExemptWord(text, hans, i)) continue;
      hits.push({ char: hans, shouldBe: hant });
      break; // 同一个字只报一次（与旧实现的 `includes` 口径一致）
    }
  }
  return hits;
}

/**
 * 判一条译文是不是「繁体写法」。
 *
 * 两道判定，缺一不可：
 *
 * 1. **整串定点**：把译文再转一次 `zh-Hant`，结果必须还是它自己。
 *    用 `zh-Hant`（只换字形，不套台湾用词）而不是 `zh-TW`，是因为仓库既有译文
 *    全部满足这个定点性质、而不满足 `zh-TW` 定点（`選擇字段` → `選擇欄位`）——
 *    换用 `zh-TW` 会把既有词条全判红。这条口径只负责挡住「整串没转」，
 *    用词本地化不在守卫范围（见 `docs/11-ops.md` §28.5）。
 *
 * 2. **逐字兜底**：zhconv 的词级规则会放过 `里`/`后` 这类字（见
 *    `HANS_CHARS_MISSED_BY_ZHCONV` 的说明）。只做第 1 步，`庫里` 会被判成繁体。
 *    这一步按**词**判语境（`HANS_CHAR_CONTEXT_EXCEPTIONS`）：`公里`/`皇后` 这类
 *    繁简同形的词不报，`表格里`/`3 天后` 这类要转的照报（#638）。
 *
 * @param {string} value 词典译文
 * @param {(text: string) => string} toHant 转繁体字形的函数（`zhconv(text, "zh-Hant")`）
 * @returns {boolean}
 */
export function isTraditional(value, toHant) {
  if (toHant(value) !== value) return false;
  return residualSimplifiedChars(value).length === 0;
}

/**
 * 繁体词典的三类缺口。
 *
 * - `missing`：键在英文词典里有（= 这个键确实会被界面用上），繁体词典里没有
 *   → `t()` 原样返回简体 key，界面切到「繁體中文」后那一处仍是简体。
 *   键集以**英文词典**为准：它才是「界面用到哪些键」的权威登记表
 *   （`check-i18n.mjs` 规则 1 已经要求源码里每个 `t("…")` 键都在英文词典里；
 *   而经变量传进 `t()` 的键——左栏、回收区筛选、导入列名那些——只登记在英文词典里，
 *   字面量扫描收不到它们）。
 * - `notTraditional`：有译文，但译文里还有简体字形。`t()` 会把简体译文显示出来，
 *   同样是用户看得见的缺陷。
 *
 * @param {Map<string, string>} registryKeys 键的权威登记表（英文词典）
 * @param {Map<string, string>} dict 繁体词典
 * @param {(text: string) => string} toHant
 * @returns {{ missing: string[], notTraditional: [string, string][] }}
 */
export function zhHantOffenses(registryKeys, dict, toHant) {
  const missing = [];
  const notTraditional = [];
  for (const key of registryKeys.keys()) {
    const value = dict.get(key);
    if (value === undefined) {
      missing.push(key);
    } else if (!isTraditional(value, toHant)) {
      notTraditional.push([key, value]);
    }
  }
  return { missing, notTraditional };
}

/**
 * 数据表里会被 `t()` 消费的中文字面量（`label: "艺术家"`、`note: "…"` 这种）。
 *
 * 为什么要单独收这一类：界面上的导航标题、回收区筛选桶、导入列名都写在数据表里，
 * 渲染处是 `t(it.label)` / `t(b.label, lang)`——**键经变量传入，字面量扫描看不见**。
 * 2026-12-06 的验证会话就是从这里突破守卫的：把 `dict.zh-hant.ts` 里的 `编码修复`
 * 改回简体，守卫 exit 0、用例全绿，而「编码修复」正是 `railNav.ts` 里
 * `t(it.label)` 渲染出来的左栏入口（用户直接看得见）。
 *
 * 收法：先看源码里哪些属性名真的被交给过 `t()`（`t(it.label)` → `label`），
 * 再按这些属性名去收集 `属性名: "中文字面量"`。只收「被 t() 用过」的属性名，
 * 是为了不把 `reason: "…"`（原样透传的后端原文）这类误算成待翻译文案。
 *
 * @param {{ path: string, text: string }[]} sources
 * @param {Set<string>} tProps 被 `t(<ident>.<prop>)` 用过的属性名
 * @returns {Map<string, string>} 字面量 → 首次出现的文件
 */
export function collectDataTableKeys(sources, tProps) {
  const out = new Map();
  if (tProps.size === 0) return out;
  for (const { path: file, text } of sources) {
    for (const prop of tProps) {
      const re = new RegExp(`\\b${prop}\\s*:\\s*"((?:[^"\\\\]|\\\\.)*)"`, "g");
      let m;
      while ((m = re.exec(text))) {
        const value = decodeLiteral(m[1]);
        if (!/[\u4e00-\u9fff]/.test(value)) continue;
        if (!out.has(value)) out.set(value, file);
      }
    }
  }
  return out;
}

/**
 * 源码里哪些属性名被交给了 `t()`（`t(it.label)` / `t(b.label, lang)` → `label`）。
 *
 * @param {{ path: string, text: string }[]} sources
 * @returns {Set<string>}
 */
export function collectTranslatedProps(sources) {
  const props = new Set();
  for (const { text } of sources) {
    const re = /\bt\(\s*[A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)*\.([A-Za-z_$][\w$]*)\s*[,)]/g;
    let m;
    while ((m = re.exec(text))) props.add(m[1]);
  }
  return props;
}

/**
 * 繁体词典里所有含简体字形的条目（不看键是否被用到）。
 *
 * 与 `zhHantOffenses` 的区别：那个只看登记表里的键，这个看**整本词典**。
 * 用途是「译文一律要是繁体」这条硬规则——词典里躺着一条简体译文，
 * 哪天有人把它接上，用户就看到简体。
 *
 * @param {Map<string, string>} dict 繁体词典
 * @param {(text: string) => string} toHant
 * @returns {[string, string][]} [键, 译文]
 */
export function nonTraditionalEntries(dict, toHant) {
  const out = [];
  for (const [key, value] of dict) {
    if (!isTraditional(value, toHant)) out.push([key, value]);
  }
  return out;
}
