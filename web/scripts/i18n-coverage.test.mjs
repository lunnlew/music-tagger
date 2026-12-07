import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { zhconv } from "zhconv";

import {
  collectDataTableKeys,
  collectTranslateKeys,
  collectTranslatedProps,
  isTraditional,
  nonTraditionalEntries,
  parseDictionary,
  residualSimplifiedChars,
  zhHantOffenses,
} from "./lib/i18n-coverage.mjs";
import { collectUiChineseLiterals } from "./lib/i18n-ast.mjs";

/**
 * 繁体覆盖守卫（#610）的行为测试。
 *
 * 守卫要守的是「界面切到『繁體中文』后不该出现简体」。这条守卫曾经有个洞：
 * 只从字面量 `t("…")` 收键，而界面上大量文案是**键经变量传入**的
 * （左栏 `t(it.label)`、回收区筛选桶 `t(b.label, lang)`、命令面板导航行）。
 * 于是把 `编码修复` 的译文改回简体，守卫 exit 0、用例全绿，而左栏入口
 * 实际显示简体——这正是 2026-12-06 验证会话用的反例。
 *
 * 现在的键集口径取三路并集：字面量键 ∪ 英文词典键 ∪ 数据表字面量键。
 * 下面第 1 组测判定逻辑，第 2 组专门测那三路来源（含上述反例），
 * 第 3 组拿真仓库扫一遍。
 */

const HERE = path.dirname(fileURLToPath(import.meta.url));
const SRC = path.join(HERE, "..", "src");
const toHant = (text) => zhconv(text, "zh-Hant");

// ---------- 1. 判定逻辑 ----------

test("缺条的键会被判为缺口", () => {
  const registry = new Map([["目标已存在", "OrganizePage.tsx"]]);
  const { missing, notTraditional } = zhHantOffenses(registry, new Map(), toHant);
  assert.deepEqual(missing, ["目标已存在"]);
  assert.deepEqual(notTraditional, []);
});

test("有繁体译文时不算缺口", () => {
  const registry = new Map([["目标已存在", "OrganizePage.tsx"]]);
  const dict = new Map([["目标已存在", "目標已存在"]]);
  const { missing, notTraditional } = zhHantOffenses(registry, dict, toHant);
  assert.deepEqual(missing, []);
  assert.deepEqual(notTraditional, []);
});

test("有译文但译文仍是简体时算缺口", () => {
  const registry = new Map([["目标已存在", "OrganizePage.tsx"]]);
  // 词典值没转：繁体界面会直接显示简体（正是 #610 的现象）
  const dict = new Map([["目标已存在", "目标已存在"]]);
  const { missing, notTraditional } = zhHantOffenses(registry, dict, toHant);
  assert.deepEqual(missing, []);
  assert.deepEqual(notTraditional, [["目标已存在", "目标已存在"]]);
});

test("繁体判定是定点：繁体过、简体不过", () => {
  assert.equal(isTraditional("這一頁出了點問題", toHant), true);
  assert.equal(isTraditional("这一页出了点问题", toHant), false);
  // 简繁同形的键本来就不需要转，不能误判成缺口
  assert.equal(isTraditional("版本", toHant), true);
  assert.equal(isTraditional("ISRC", toHant), true);
});

test("zhconv 词级规则放过的字形也判为简体（库裡 / 天後）", () => {
  // 这是第 3 轮验证的 B1 最小复现：zhconv("库里","zh-Hant") === "庫里"，
  // 整串定点判定对它恒真，于是「庫里」被当成合法繁体放过去。
  // 而「里」在方位词位置就是「裡」的简体形（方向已证：
  // zhconv("這裡","zh-Hans") === "这里"、zhconv("庫裡","zh-Hans") === "库里"）。
  assert.equal(toHant("庫里"), "庫里", "前提：zhconv 确实不改这个字");
  assert.equal(isTraditional("庫里", toHant), false, "庫里 必须被判为简体");
  assert.equal(isTraditional("庫裡", toHant), true, "庫裡 是正确繁体");

  // 同一句里既有对的字形又有漏转的字形（真实缺陷形态）
  assert.equal(isTraditional("在表格里點一首，這裡會顯示", toHant), false);
  assert.equal(isTraditional("在表格裡點一首，這裡會顯示", toHant), true);

  // 「后」同理：时间语境该是「後」
  assert.equal(isTraditional("刪除的文件 {n} 天后自動清理", toHant), false);
  assert.equal(isTraditional("刪除的文件 {n} 天後自動清理", toHant), true);

  // 专有名词不能被牵连：仓库里是「周杰倫」，zhconv 会转「杰」但这里本来就对
  assert.equal(isTraditional("周杰倫 · 2003 · 11 首", toHant), true);
});

test("语境相关的「里/后」按词判，不报假阳性（#638）", () => {
  // 「里」「后」是语境相关的字：这些词里繁简同形，报出来等于**教人把对的字改错**
  // （`公里` → `公裡`、`皇后` → `皇後`）。实测 zhconv 对它们是定点，
  // 也就是说「正确写法」恰恰会被旧的逐字表判红。
  for (const word of [
    "公里",
    "里程",
    "英里",
    "萬里",
    "千里",
    "鄰里",
    "故里",
    "里拉",
    "華里",
  ]) {
    assert.equal(isTraditional(word, toHant), true, `${word} 繁简同形，不该被判为简体`);
  }
  for (const word of ["皇后", "太后", "影后", "歌后", "王后", "后妃", "天后宮", "后冠"]) {
    assert.equal(isTraditional(word, toHant), true, `${word} 繁简同形，不该被判为简体`);
  }
  // 方向性反例：「海里」不是例外词。它是「海里/海裡」两读的词 ——
  // 「一海里」（长度单位）繁简同形，但「在海里游泳」「海里的魚」里是方位「裡」，
  // 必须转。既然同一个词两读，按词放行就会**静默放过方位语义**（正是本单要修的
  // 那类缺陷），所以宁可让它报警、由人来判，也不把它加进例外表。
  assert.equal(isTraditional("海里", toHant), false, "海里 两读，不得静默放行");
  assert.equal(isTraditional("在海里游泳", toHant), false, "在海里 是方位「裡」，必须报");
  assert.equal(isTraditional("海里的魚", toHant), false, "海里的 是方位「裡」，必须报");
  assert.equal(isTraditional("庫里", toHant), false, "庫里 的「里」要转");
  assert.equal(isTraditional("表格里", toHant), false, "表格里 的「里」要转");
  assert.equal(isTraditional("3 天后", toHant), false, "3 天后 的「后」要转");
  assert.equal(isTraditional("删除的文件 {n} 天后自动清理", toHant), false);

  // 同一段文本里既有例外词、也有真要转的同字 ⇒ 仍然要报
  assert.equal(isTraditional("公里 表格里", toHant), false);
  assert.deepEqual(residualSimplifiedChars("公里 表格里"), [{ char: "里", shouldBe: "裡" }]);
  assert.deepEqual(residualSimplifiedChars("公里"), []);

  // 「天后」是条件例外：独立词（皇后那个「后」）不转，时长语义（N 天后）要转。
  assert.equal(isTraditional("天后", toHant), true, "天后 的「后」不转");
  assert.equal(isTraditional("歌后", toHant), true, "歌后 的「后」不转");
  assert.equal(isTraditional("三天后", toHant), false, "三天后 的「后」要转");
  assert.equal(isTraditional("3 天后", toHant), false, "3 天后 的「后」要转");
  assert.equal(isTraditional("天后宮", toHant), true);

  // 时长判据不能只认阿拉伯数字/中文数字（验证残余 1）：
  // 占位符与文字量词同样是「N 天后」，漏掉就把要转的「後」静默放过。
  for (const s of ["{n} 天后", "N 天后", "%d 天后", "數天后", "若干天后"]) {
    assert.equal(isTraditional(s, toHant), false, `${s} 是时长语义，必须报`);
  }
  // 也不能扫整段前缀（验证残余 2）：句中**别处**有数字，不代表这个「天后」是时长。
  // 误报的后果正是本单要消灭的那类 —— 报错文案会写「天后→天後」，教人改错。
  for (const s of ["80 年代的天后", "2003 年的天后", "第 3 名的天后"]) {
    assert.equal(isTraditional(s, toHant), true, `${s} 的「天后」是独立词，不该报`);
  }

  // 例外词是子串匹配时，词尾紧跟方位词头会吞掉真缺陷（验证残余 3）：
  // `王后面` 是「…的后方」，那个「后」要转。
  for (const s of ["國王后面", "王后面", "影后面", "歌后面"]) {
    assert.equal(isTraditional(s, toHant), false, `${s} 的「后」是方位语义，必须报`);
  }
  // 但 `后` 后面不是方位词头时仍照旧豁免
  assert.equal(isTraditional("皇后。", toHant), true);
  // 注意用繁体「與」：这条测的是「后」的豁免，别让别的字的简体混进来
  // （`皇后与太后` 会因「与」未转而判 false —— 那是守卫的正确行为，不是「后」的问题）。
  assert.equal(isTraditional("皇后與太后", toHant), true);
});

test("非繁体条目按整本词典扫，不看键有没有被用到", () => {
  assert.deepEqual(residualSimplifiedChars("庫裡"), []);
  assert.deepEqual(residualSimplifiedChars("庫里"), [{ char: "里", shouldBe: "裡" }]);
  assert.deepEqual(residualSimplifiedChars("3 天后"), [{ char: "后", shouldBe: "後" }]);
  // 简体原文整串都命中，两处都要报
  assert.deepEqual(
    residualSimplifiedChars("库里 3 天后").map((h) => h.char),
    ["里", "后"],
  );
  const dict = new Map([
    ["用到的键", "用到的键"],
    ["还没接上的键", "还没接上的键"],
    ["已转好的键", "已轉好的鍵"],
  ]);
  assert.deepEqual(nonTraditionalEntries(dict, toHant), [
    ["用到的键", "用到的键"],
    ["还没接上的键", "还没接上的键"],
  ]);
});

test("解析词典时，对象字面量与 Object.assign 追加块都要读到", () => {
  const src = [
    "export const ZH_HANT: Record<string, string> = {",
    '  "新增": "新增",',
    '  "多行键":',
    '    "多行值",',
    "};",
    "Object.assign(ZH_HANT, {",
    '  "后补": "後補",',
    "});",
  ].join("\n");
  const dict = parseDictionary(src);
  assert.equal(dict.get("新增"), "新增");
  assert.equal(dict.get("多行键"), "多行值");
  assert.equal(dict.get("后补"), "後補");
});

// ---------- 2. 键的三路来源 ----------

test("扫 t() 键：三种引号都收，转义还原成真字符", () => {
  const used = collectTranslateKeys([
    { path: "A.tsx", text: 'const a = t("目标已存在"); const b = t(变量); const c = t(`模板 ${x}`);' },
    { path: "B.tsx", text: "const d = t('单引号键');" },
    { path: "C.tsx", text: 'const e = t("带\\n换行的键");' },
  ]);
  // 模板串带 ${} 不收（那是拼出来的键，没法静态登记）；
  // `\n` 还原成真换行——词典里的键也是真换行，不还原就会算成两条。
  assert.deepEqual([...used.keys()], ["目标已存在", "单引号键", "带\n换行的键"]);
  assert.equal(used.get("目标已存在"), "A.tsx");
});

test("能认出被 t() 消费的属性名（键经变量传入的那些）", () => {
  const props = collectTranslatedProps([
    { path: "StageRail.tsx", text: "const a = t(it.label); const b = t(g.title);" },
    { path: "TrashPage.tsx", text: "const c = t(b.label, lang);" },
    { path: "Other.tsx", text: "const d = t(staticKey);" },
  ]);
  assert.deepEqual([...props].toSorted(), ["label", "title"]);
});

test("数据表字面量：只收被 t() 用过的属性名，且只收带中文的", () => {
  const sources = [
    {
      path: "railNav.ts",
      text: [
        'const A = { label: "编码修复", to: "/tools/repair" };',
        'const B = { reason: "后端原文", label: "Browse" };',
      ].join("\n"),
    },
  ];
  const props = collectTranslatedProps([{ path: "Rail.tsx", text: "t(it.label);" }]);
  const got = collectDataTableKeys(sources, props);
  // `reason` 没被 t() 用过，原样透传，不该被算成待翻译文案
  assert.deepEqual([...got.keys()], ["编码修复"]);
  assert.equal(got.get("编码修复"), "railNav.ts");
});

test("反例：变量传入的键被改回简体，守卫必须报出来", () => {
  // 这一条复刻 2026-12-06 验证会话用的反例：
  // 左栏入口「编码修复」由 t(it.label) 渲染，键不在任何 t("…") 字面量里。
  const sources = [
    { path: "railNav.ts", text: 'const items = [{ label: "编码修复", to: "/tools/repair" }];' },
    { path: "StageRail.tsx", text: "{items.map((it) => <span>{t(it.label)}</span>)}" },
  ];
  const tProps = collectTranslatedProps(sources);
  const registry = new Map(collectDataTableKeys(sources, tProps));
  // 英文词典不登记这个键时，靠数据表这一路也要能把它拉进键集
  assert.deepEqual([...registry.keys()], ["编码修复"]);

  const dict = new Map([["编码修复", "编码修复"]]); // 回归：译文没转繁体
  const { missing, notTraditional } = zhHantOffenses(registry, dict, toHant);
  assert.deepEqual(missing, []);
  assert.deepEqual(notTraditional, [["编码修复", "编码修复"]]);

  // 删掉译文的形态同样要报（缺条）
  assert.deepEqual(zhHantOffenses(registry, new Map(), toHant).missing, ["编码修复"]);
});

// ---------- 3. 仓库现状 ----------

function repoSources() {
  const sources = [];
  (function walk(dir) {
    for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
      const p = path.join(dir, e.name);
      if (e.isDirectory()) walk(p);
      else if (/\.tsx?$/.test(e.name) && !p.includes(path.join("i18n", "dict."))) {
        sources.push({
          path: path.relative(SRC, p).replace(/\\/g, "/"),
          text: fs.readFileSync(p, "utf8"),
        });
      }
    }
  })(SRC);
  return sources;
}

const dictOf = (name) => parseDictionary(fs.readFileSync(path.join(SRC, "i18n", name), "utf8"));

test("英文与繁体词典的键集完全一致（繁体不能比英文少一条）", () => {
  const en = dictOf("dict.en.ts");
  const zh = dictOf("dict.zh-hant.ts");
  const enOnly = [...en.keys()].filter((k) => !zh.has(k));
  const zhOnly = [...zh.keys()].filter((k) => !en.has(k));
  assert.deepEqual(enOnly, [], `繁体词典缺 ${enOnly.length} 条`);
  assert.deepEqual(zhOnly, [], `繁体词典多出 ${zhOnly.length} 条（英文界面会漏中文）`);
});

test("繁体词典覆盖受检键集，且每条译文都是繁体", () => {
  const sources = repoSources();
  const dict = dictOf("dict.zh-hant.ts");
  const registry = new Map(dictOf("dict.en.ts"));
  for (const [k, file] of collectTranslateKeys(sources)) if (!registry.has(k)) registry.set(k, file);
  for (const [k, file] of collectDataTableKeys(sources, collectTranslatedProps(sources))) {
    if (!registry.has(k)) registry.set(k, file);
  }

  const { missing, notTraditional } = zhHantOffenses(registry, dict, toHant);
  assert.deepEqual(
    missing.map((k) => `${registry.get(k) ?? "英文词典"}: ${k}`),
    [],
    `繁体词典缺 ${missing.length} 条（繁体界面会显示简体原文）`,
  );
  assert.deepEqual(
    notTraditional.map(([k, v]) => `${k} → ${v}`),
    [],
    `繁体译文里还有简体字形 ${notTraditional.length} 条`,
  );
});

test("整本繁体词典没有简体条目（含暂时没用到的）", () => {
  const bad = nonTraditionalEntries(dictOf("dict.zh-hant.ts"), toHant);
  assert.deepEqual(
    bad.map(([k, v]) => `${k} → ${v}`),
    [],
    `繁体词典里躺着 ${bad.length} 条简体译文`,
  );
});

// ---------- 4. 独立 oracle：不复用守卫的键集装配 ----------

/**
 * 上一版守卫的盲区在「键集怎么算」——它按属性名枚举已知写法，
 * 于是字段标签表（`{ disc_no: "碟号" }` 被 `t(FIELD_LABEL[x] ?? x)` 渲染）
 * 整类漏收。如果这条断言也用守卫的 `lib` 装配键集，它就会跟着一起绿，
 * 等于把盲区复制一份。所以这里**直接用运行时词典对象**（import 真模块，
 * 不是正则解析文本）+ AST 扫出来的字面量做差集，与守卫的实现互不依赖。
 */
test("独立 oracle：AST 扫出的界面中文字面量，两本词典都必须收录", async () => {
  const { EN } = await import("../src/i18n/dict.en.ts");
  const { ZH_HANT } = await import("../src/i18n/dict.zh-hant.ts");

  const literals = collectUiChineseLiterals(SRC);
  const keys = [...new Set(literals.map((r) => r.key))];

  const where = (key) => {
    const hit = literals.find((r) => r.key === key);
    return hit ? `${hit.file}:${hit.line}` : "?";
  };

  const missingEn = keys.filter((k) => !(k in EN));
  assert.deepEqual(
    missingEn.map((k) => `${where(k)}: ${k}`),
    [],
    `英文词典缺 ${missingEn.length} 条界面文案（英文界面会露出中文）`,
  );

  const missingZh = keys.filter((k) => !(k in ZH_HANT));
  assert.deepEqual(
    missingZh.map((k) => `${where(k)}: ${k}`),
    [],
    `繁体词典缺 ${missingZh.length} 条界面文案（繁体界面会露出简体）`,
  );

  // 译文也必须是繁体：有键但值是简体，界面照样显示简体
  const notTrad = keys.filter((k) => k in ZH_HANT && !isTraditional(ZH_HANT[k], toHant));
  assert.deepEqual(
    notTrad.map((k) => `${where(k)}: ${k} → ${ZH_HANT[k]}`),
    [],
    `${notTrad.length} 条界面文案的繁体的译文仍是简体字形`,
  );
});

test("AST 收集覆盖「字段标签表」与「标签收集器」两种形态", async () => {
  const keys = new Set(collectUiChineseLiterals(SRC).map((r) => r.key));
  // 字段标签表：{ disc_no: "碟号" }，渲染处是 t(FIELD_LABEL[x] ?? x)
  assert.equal(keys.has("碟号"), true, "扩展字段表里的「碟号」没被收到");
  assert.equal(keys.has("发行日期"), true, "扩展字段表里的「发行日期」没被收到");
  // 元组表：[["track_no", "轨号"]]
  assert.equal(keys.has("轨号"), true, "历史页版本对比的「轨号」没被收到");
  // 标签收集器实参：push("已补", "applied")
  assert.equal(keys.has("已补"), true, "任务中心的「已补」没被收到");
  // 假数据不该进来：mockTracks.ts 的示例曲名不是界面文案
  assert.equal(keys.has("晴天"), false, "假数据里的示例曲名不该算界面文案");
});
