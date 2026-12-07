import test from "node:test";
import assert from "node:assert/strict";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { ReviewWhy } from "../src/features/review/ReviewWhy.ts";

/**
 * #655 / 父单 #7 AC3：复核抽屉必须解释「为什么」，而不是只给一个百分比。
 *
 * 断言刻意钉在**渲染结果**上，不钉组件源码形状：
 * - 删掉分差那一行 → 分差用例红；
 * - 把 known 的 `=== false` 判断去掉（七维恒「有可比信息」）→ unknown 用例红；
 * - 有冲突却仍说「没有独立来源信号」→ 来源用例红。
 */

/** 与 i18n 的 `t()` 同形的替身：只做 `{key}` 插值，不读 localStorage。 */
const translate = (key, vars) =>
  vars
    ? Object.entries(vars).reduce((out, [k, v]) => out.split(`{${k}}`).join(String(v)), key)
    : key;

const render = ({ conflicting = 0, ...props }) =>
  renderToStaticMarkup(
    createElement(ReviewWhy, { t: translate, conflictCount: conflicting, ...props }),
  );

const allKnown = () => ({
  title: true,
  artist: true,
  album: true,
  duration: true,
  track: true,
  trust: true,
  year: true,
});

/** 取某一维那一行的 HTML：按 `<div class="kv"` 切开，找带该 testid 的那段。 */
const rowFor = (html, key) =>
  html.split('<div class="kv"').find((p) => p.includes(`data-testid="review-known-${key}"`)) ?? "";

test("分差渲染成可读文案（不是把 0.12 直接甩给用户）", () => {
  const html = render({ margin: 0.12, known: allKnown(), sourceCount: 2 });
  assert.match(html, /data-testid="review-drawer-margin"/);
  assert.match(html, /第一名领先第二名 0\.12 分/);
});

test("known === false 的维度被标成「没有可比信息」，且真的半透明", () => {
  const known = { ...allKnown(), album: false };
  const html = render({ margin: null, known, sourceCount: 1 });
  const album = rowFor(html, "album");
  assert.match(album, /没有可比信息/);
  assert.match(album, /opacity:0\.45/);
  const title = rowFor(html, "title");
  assert.match(title, /有可比信息/);
  assert.doesNotMatch(title, /没有可比信息/);
});

test("七维 known 全部渲染，一个不少", () => {
  const html = render({ margin: null, known: allKnown(), sourceCount: 1 });
  for (const key of ["title", "artist", "album", "duration", "track", "trust", "year"]) {
    assert.match(html, new RegExp(`data-testid="review-known-${key}"`), `缺维度 ${key}`);
  }
});

test("多来源且无分歧 → 说「N 个来源一致」，不能说成没有来源信号", () => {
  const html = render({ margin: null, known: allKnown(), sourceCount: 3, conflicting: 0 });
  assert.match(html, /data-testid="review-drawer-source-signal"/);
  assert.match(html, /3 个来源一致/);
  assert.doesNotMatch(html, /没有独立来源信号/);
});

/** 第 2 轮验证阻塞项的另一半：两源同值（一致证据）绝不能被说成「没有独立来源信号」。 */
test("两源同值也算有来源信号（不能说成没有独立来源信号）", () => {
  const html = render({ margin: null, known: allKnown(), sourceCount: 2, conflicting: 0 });
  assert.match(html, /2 个来源一致/);
  assert.doesNotMatch(html, /没有独立来源信号/);
});

/**
 * #655 验证轮 1 的阻塞项回归：真实的两源冲突条目曾被判成「单来源」，
 * 于是界面说出「没有独立来源信号：高分只说明文字相似」——数据里明明有第二个来源的异值。
 */
test("有其它来源的不同值时先说冲突，绝不说「没有独立来源信号」", () => {
  const html = render({
    margin: null,
    known: allKnown(),
    sourceCount: 2,
    conflicting: 2,
  });
  assert.match(html, /2 处字段有其它来源的不同值/);
  assert.doesNotMatch(html, /没有独立来源信号/);
  assert.doesNotMatch(html, /个来源一致/);
});

test("单来源时明说「高分不等于已证实」", () => {
  const one = render({ margin: null, known: allKnown(), sourceCount: 1, conflicting: 0 });
  assert.match(one, /没有独立来源信号：高分只说明文字相似，不能当成已被证实/);
});

/**
 * #688 R3：两个信号都缺时**整块提前返回**是**刻意如此**的契约，不是漏渲染。
 *
 * 维护者 2026-12-07 21:10 裁决「非文件元数据就不应该写盘」= #688 的**选项 A**
 * （维持现状：evidence 不进写盘口径）。选项 A 的 R3 明确「维持整块提前返回」，
 * 并要求把这条断言标成「刻意如此」（2026-12-09 13:20 前无人反对即按此口径落定）。
 *
 * 被否掉的另外两条：选项 B（把 evidence 透传进写盘 payload）改了写盘口径；
 * 选项 C（两个信号都缺时仍渲染「来源」行）被「维持现状」覆盖。
 *
 * 所以这条断言的作用从「钉住当前实现」升级为「钉住口径」——
 * 以后谁想让它渲染，必须先改 #688 的口径（走 §10 裁决），而不是顺手改断言。
 */
test("两个信号都缺时整块不出现（刻意如此：#688 选项 A / R3 维持整块提前返回）", () => {
  assert.equal(render({ margin: null, known: null, sourceCount: 1 }), "");
});

test("只有 known 没有 margin（或反过来）时仍然渲染，不因为一半缺失就整块消失", () => {
  assert.match(render({ margin: null, known: allKnown(), sourceCount: 1 }), /review-drawer-why/);
  assert.match(render({ margin: 0.3, known: null, sourceCount: 1 }), /review-drawer-why/);
  assert.doesNotMatch(
    render({ margin: 0.3, known: null, sourceCount: 1 }),
    /review-known-title/,
  );
});

/* ---------- #706 / 父单 #7 AC3：逐字段置信度（「有多像」） ---------- */

const allConf = (over = {}) => ({
  title: 0.91,
  artist: 0.62,
  album: 0.5,
  duration: 0.87,
  track: 0.4,
  trust: 0.7,
  year: 0.33,
  ...over,
});

test("有置信度时把「有多像」按百分比摆出来，而不是只写「有可比信息」", () => {
  const html = render({
    margin: null,
    known: allKnown(),
    fieldConfidence: allConf(),
    sourceCount: 1,
  });
  const title = rowFor(html, "title");
  assert.match(title, /相似度 91%/);
  assert.doesNotMatch(title, /有可比信息/);
  assert.match(rowFor(html, "duration"), /相似度 87%/);
});

test("置信度里的 null 维仍是「没有可比信息」，不能被写成 0%", () => {
  const html = render({
    margin: null,
    known: { ...allKnown(), album: false },
    fieldConfidence: allConf({ album: null }),
    sourceCount: 1,
  });
  const album = rowFor(html, "album");
  assert.match(album, /没有可比信息/);
  assert.match(album, /opacity:0\.45/);
  assert.doesNotMatch(album, /相似度/);
});

/** 0 是真实结论「完全不像」，掉进 `if (confidence)` 这类 falsy 判断就会变成缺值。 */
test("置信度 0 是真实值：渲染「相似度 0%」，不能说成没有可比信息", () => {
  const html = render({
    margin: null,
    known: allKnown(),
    fieldConfidence: allConf({ year: 0 }),
    sourceCount: 1,
  });
  const year = rowFor(html, "year");
  assert.match(year, /相似度 0%/);
  assert.doesNotMatch(year, /没有可比信息/);
});

/** #706 之前的老 payload：只有掩码没有数字。退回文案，不能凭空造分数。 */
test("老 payload（有 known 无 field_confidence）退回「有可比信息」，且不出现百分比说明", () => {
  const html = render({ margin: null, known: allKnown(), sourceCount: 1 });
  assert.match(rowFor(html, "title"), /有可比信息/);
  assert.doesNotMatch(html, /相似度/);
  assert.doesNotMatch(html, /review-drawer-confidence-note/);
});

/** 反过来：没有掩码但有置信度时，整块仍要出现（否则新数据在旧后端组合下静默丢失）。 */
test("只有 field_confidence 没有 known 时 still 渲染百分比", () => {
  const html = render({
    margin: null,
    known: null,
    fieldConfidence: allConf(),
    sourceCount: 1,
  });
  assert.match(html, /review-drawer-why/);
  assert.match(rowFor(html, "title"), /相似度 91%/);
});

test("有数字时补一句「不是这条建议对的概率」，防止把相似度读成置信度", () => {
  const html = render({
    margin: null,
    known: allKnown(),
    fieldConfidence: allConf(),
    sourceCount: 1,
  });
  assert.match(html, /data-testid="review-drawer-confidence-note"/);
  assert.match(html, /不是「这条建议对的概率」/);
});

/* ---------- #712：PR #711 的两条残余（行为已对，缺的是断言） ---------- */

/**
 * R1：`hasNumbers` 必须是 `some`，不是 `every`。
 *
 * 真实 payload 常有一维 unknown（后端写 null），此时免责说明必须仍在：
 * 改成 `every`（要求七维全是数字）会让整句说明静默消失，
 * 用户把 91% 读成「这条建议 91% 正确」的概率 —— 正是 #7 AC3「无信号时不误导」要防的那一半。
 *
 * 变异方向：`ReviewWhy.ts` 的 `some` → `every` ⇒ 本用例红。
 */
test("有一维是 null 时免责说明仍出现（some 语义，不是 every）", () => {
  const html = render({
    margin: null,
    known: { ...allKnown(), album: false },
    fieldConfidence: allConf({ album: null }),
    sourceCount: 1,
  });
  assert.match(html, /data-testid="review-drawer-confidence-note"/);
  assert.match(html, /不是「这条建议对的概率」/);
});

/**
 * R2：百分比是四舍五入，不是截断。
 *
 * 现有夹具全是恰好两位小数（0.91 / 0.87 / 0.33），取整方式不同看不出差别；
 * 真实相似度是 4 位小数，0.876 必须显示 88%。
 *
 * 变异方向：`ReviewWhy.ts` 的 `Math.round` → `Math.floor` ⇒ 本用例红。
 */
test("相似度按四舍五入取整：0.876 显示 88%（不是截断成 87%）", () => {
  const html = render({
    margin: null,
    known: allKnown(),
    fieldConfidence: allConf({ title: 0.876 }),
    sourceCount: 1,
  });
  assert.match(rowFor(html, "title"), /相似度 88%/);
});
