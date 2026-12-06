import test from "node:test";
import assert from "node:assert/strict";
import { EN } from "../src/i18n/dict.en.ts";
import { ZH_HANT } from "../src/i18n/dict.zh-hant.ts";

/**
 * 整理归档「本次执行结果」的逐行原因文案（#514 第 4 条）。
 *
 * 这些键就是界面上会出现的逐行原因；英文与繁体词典必须都有译文，
 * 否则英文/繁体界面会直接显示中文——这正是 #483 抱怨的那个缺口。
 *
 * 键表在这里写死（不 import 实现模块），是为了让本用例在**基线**上就能红：
 * 基线的词典里根本没有这些译文，红的就是「英文界面显示中文」这件事本身。
 * 实现模块那侧另有 `organize-reason-label.test.mjs` 断言映射与词典的一致性。
 */
const ORGANIZE_REASON_I18N_KEYS = [
  "已就位",
  "目标已存在",
  "与同批其他曲目的目标相同",
  "与第 {id} 首目标相同",
  "被锁阻止",
  "缺字段",
  "无库根",
  "无所属库",
  "源不存在",
  "记反向清单失败",
  "锁查询失败",
  "预演状态异常",
];

test("英文词典覆盖整理逐行原因", () => {
  for (const key of ORGANIZE_REASON_I18N_KEYS) {
    assert.ok(EN[key], `EN 缺 ${key}（英文界面会露出中文）`);
  }
});

test("繁体词典覆盖整理逐行原因", () => {
  for (const key of ORGANIZE_REASON_I18N_KEYS) {
    assert.ok(ZH_HANT[key], `ZH_HANT 缺 ${key}（繁体界面会露出简体）`);
  }
});
