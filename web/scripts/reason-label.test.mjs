import test from "node:test";
import assert from "node:assert/strict";
import { reasonLabel } from "../src/features/review/reasonLabel.ts";

/** 中文是源语言：identity t 直接返回 i18n key，便于断言映射到的中文键。 */
const identity = (key) => key;

test("known gate reason codes map to Chinese i18n keys", () => {
  const cases = [
    ["low_confidence", "置信度不足"],
    ["policy:L1_fill_only", "L1 只补空，不覆盖已有值"],
    ["policy:overwrite_not_allowed", "当前级别不允许覆盖已有值"],
    ["policy:L1", "被分级拦下"],
    ["policy:L2", "被分级拦下"],
    ["policy:L3", "被分级拦下"],
    ["policy:L4", "被分级拦下"],
    // 动态门槛码：阈值嵌在 code 里，不能逐字列举
    ["policy:below_floor:0.60", "置信度不足"],
    // 按档熔断的降级码（#473）：下界嵌在 code 里，用户不该看到内部标识
    ["policy:band_degraded:0.812", "本档抽检精度失准，已降级为建议"],
    // 逐维相似度不足的覆盖拦截码（#9 AC1）：分数与阈值都嵌在 code 里
    ["policy:field_low_confidence:0.62<0.90", "这一维的相似度不足，不覆盖已有值"],
    // 候选分差不足的覆盖拦截码（#9 AC1 / #461 残余 1 / #823）：两个数字都嵌在 code 里。
    // 不翻的话复核队列显示 `policy:low_margin:0.03<0.10` —— 而它正是
    // 「为什么没自动覆盖」最常出现的那个答案。
    ["policy:low_margin:0.03<0.10", "第一名领先太少，不覆盖已有值"],
    // 冲突闸（#461 残余 1 / #823）：固定码，没有阈值。
    ["policy:conflict_pending", "这一项有其它来源的不同值，先裁决再覆盖"],
    // 迭代 11 / P1-2：交互式接受与自动/批量同口径后也会出现的码。
    ["no_confidence", "未带置信度"],
    ["policy:L0", "L0 只建议"],
    ["locked:field", "字段已锁定"],
    ["locked:track", "曲目已锁定"],
    ["locked:library", "已锁定"],
    ["locked:dir", "已锁定"],
  ];
  for (const [code, label] of cases) {
    assert.equal(reasonLabel(code, identity), label, `${code} → ${label}`);
  }
});

test("mapped labels go through t(), never hardcoded", () => {
  const prefix = (key) => `[en]${key}`;
  assert.equal(reasonLabel("policy:L1_fill_only", prefix), "[en]L1 只补空，不覆盖已有值");
  assert.equal(reasonLabel("low_confidence", prefix), "[en]置信度不足");
  assert.equal(
    reasonLabel("policy:band_degraded:0.812", prefix),
    "[en]本档抽检精度失准，已降级为建议",
  );
  // #727 R4：逐维拦截码也必须经 t()，硬编码中文在这条断言下会红。
  assert.equal(
    reasonLabel("policy:field_low_confidence:0.62<0.90", prefix),
    "[en]这一维的相似度不足，不覆盖已有值",
  );
  // #823：分差码与冲突码同样必须经 t()（硬编码中文会绕过英文/繁体词典）。
  assert.equal(
    reasonLabel("policy:low_margin:0.03<0.10", prefix),
    "[en]第一名领先太少，不覆盖已有值",
  );
  assert.equal(
    reasonLabel("policy:conflict_pending", prefix),
    "[en]这一项有其它来源的不同值，先裁决再覆盖",
  );
  assert.equal(reasonLabel("no_confidence", prefix), "[en]未带置信度");
  assert.equal(reasonLabel("policy:L0", prefix), "[en]L0 只建议");
  assert.equal(reasonLabel("locked:field", prefix), "[en]字段已锁定");
  assert.equal(reasonLabel("locked:track", prefix), "[en]曲目已锁定");
  assert.equal(reasonLabel("locked:library", prefix), "[en]已锁定");
});

test("unknown codes and normal source labels pass through unchanged", () => {
  for (const raw of [
    "policy:unmapped_future_code",
    "AcoustID 指纹命中 90%",
    "文本召回",
  ]) {
    assert.equal(reasonLabel(raw, identity), raw, `${raw} 原样展示`);
  }
});

test("null and undefined render as empty string", () => {
  assert.equal(reasonLabel(null, identity), "");
  assert.equal(reasonLabel(undefined, identity), "");
});
