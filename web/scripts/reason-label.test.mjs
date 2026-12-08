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
});

test("unknown codes and normal source labels pass through unchanged", () => {
  for (const raw of [
    "policy:unmapped_future_code",
    "AcoustID 指纹命中 90%",
    "文本召回",
    "locked:field",
  ]) {
    assert.equal(reasonLabel(raw, identity), raw, `${raw} 原样展示`);
  }
});

test("null and undefined render as empty string", () => {
  assert.equal(reasonLabel(null, identity), "");
  assert.equal(reasonLabel(undefined, identity), "");
});
