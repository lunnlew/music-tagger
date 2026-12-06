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
 * @param {{ path: string, text: string }[]} sources 每项的 `path` 只用于报错定位
 * @returns {Map<string, string>} 键 → 首次出现的文件
 */
export function collectTranslateKeys(sources) {
  const used = new Map();
  for (const { path: file, text } of sources) {
    const re = /\bt\(\s*"((?:[^"\\]|\\.)*)"/g;
    let m;
    while ((m = re.exec(text))) {
      if (!used.has(m[1])) used.set(m[1], file);
    }
  }
  return used;
}

/**
 * 解析词典文件里的 `"键": "值"` 对。
 *
 * 词典是 `ts` 的普通对象字面量（含 `Object.assign(DICT, {…})` 追加块），
 * 值可能换行写到下一行，所以中间允许任意空白。键与值都支持 `\"` 转义。
 *
 * @param {string} src 词典文件全文
 * @returns {Map<string, string>} 键 → 译文（同键重复时后者覆盖，与运行时的对象字面量一致）
 */
export function parseDictionary(src) {
  const out = new Map();
  const re = /"((?:[^"\\]|\\.)*)"\s*:\s*"((?:[^"\\]|\\.)*)"/g;
  let m;
  while ((m = re.exec(src))) out.set(m[1], m[2]);
  return out;
}

/**
 * 判一条译文是不是「繁体写法」。
 *
 * 口径是**定点**：把译文再转一次 `zh-Hant`，结果必须还是它自己。
 * 用 `zh-Hant`（只换字形，不套台湾用词）而不是 `zh-TW`，是因为仓库既有 1127 条
 * 译文全部满足这个定点性质、而不满足 `zh-TW` 定点（`選擇字段` → `選擇欄位`）——
 * 换用 `zh-TW` 会把既有词条全判红。这条口径只负责挡住「简体字形漏出来」，
 * 用词本地化不在守卫范围（见 `docs/11-ops.md` §28.5）。
 *
 * @param {string} value 词典译文
 * @param {(text: string) => string} toHant 转繁体字形的函数（`zhconv(text, "zh-Hant")`）
 * @returns {boolean}
 */
export function isTraditional(value, toHant) {
  return toHant(value) === value;
}

/**
 * 繁体词典的两类缺口。
 *
 * - `missing`：源码用到的键在繁体词典里没有 → `t()` 原样返回简体 key，
 *   界面切到「繁體中文」后那一处仍是简体。这是用户看得见的缺陷。
 * - `notTraditional`：有译文，但译文里还有简体字形。`t()` 会把简体译文显示出来，
 *   同样是用户看得见的缺陷。
 *
 * @param {Map<string, string>} usedKeys 键 → 使用位置
 * @param {Map<string, string>} dict 繁体词典
 * @param {(text: string) => string} toHant
 * @returns {{ missing: [string, string][], notTraditional: [string, string][] }}
 */
export function zhHantOffenses(usedKeys, dict, toHant) {
  const missing = [];
  const notTraditional = [];
  for (const [key, file] of usedKeys) {
    const value = dict.get(key);
    if (value === undefined) {
      missing.push([key, file]);
    } else if (!isTraditional(value, toHant)) {
      notTraditional.push([key, value]);
    }
  }
  return { missing, notTraditional };
}
