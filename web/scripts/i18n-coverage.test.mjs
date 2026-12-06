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
  zhHantOffenses,
} from "./lib/i18n-coverage.mjs";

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

test("非繁体条目按整本词典扫，不看键有没有被用到", () => {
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
