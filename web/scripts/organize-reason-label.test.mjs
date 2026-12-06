import test from "node:test";
import assert from "node:assert/strict";
import {
  ORGANIZE_REASON_KEY,
  ORGANIZE_REASON_KEYS,
  organizeReasonLabel,
} from "../src/features/organize/reasonLabel.ts";

/**
 * 整理归档「本次执行结果」的逐行原因映射（#514 第 4 条）。
 *
 * 中文是源语言：`identity` 直接返回 i18n 键，便于断言「码翻到了哪个键」；
 * `withVars` 按真实 `t()` 的做法替换 `{id}`。
 */
const identity = (key) => key;
const withVars = (key, vars) =>
  vars ? key.split("{id}").join(String(vars.id)) : key;

test("已知整理原因码翻成中文 i18n 键", () => {
  const cases = [
    ["in-place", "已就位"],
    ["target-exists", "目标已存在"],
    ["batch-conflict", "与同批其他曲目的目标相同"],
    ["locked", "被锁阻止"],
    ["missing-field", "缺字段"],
    ["no-root", "无库根"],
    ["no-library", "无所属库"],
    ["source-missing", "源不存在"],
    ["journal-failed", "记反向清单失败"],
    ["lock-failed", "锁查询失败"],
    ["plan-status", "预演状态异常"],
  ];
  for (const [code, label] of cases) {
    assert.equal(
      organizeReasonLabel({ reason_code: code, reason: "后端中文原文" }, identity),
      label,
      `${code} → ${label}`,
    );
  }
});

test("码先翻成键，再交给 t()——译文不是硬编码在模块里", () => {
  const prefix = (key) => `[en]${key}`;
  assert.equal(
    organizeReasonLabel({ reason_code: "target-exists", reason: "目标已存在" }, prefix),
    "[en]目标已存在",
  );
  assert.equal(
    organizeReasonLabel({ reason_code: "in-place", reason: "已就位" }, prefix),
    "[en]已就位",
  );
});

test("批内冲突带上先占住目标的那首曲目号", () => {
  assert.equal(
    organizeReasonLabel(
      { reason_code: "batch-conflict", conflict_with: 7, reason: "与第 7 首目标相同" },
      withVars,
    ),
    "与第 7 首目标相同",
  );
  // 没有曲目号时退回整批口径
  assert.equal(
    organizeReasonLabel(
      { reason_code: "batch-conflict", conflict_with: null, reason: "与同批其他曲目的目标相同" },
      identity,
    ),
    "与同批其他曲目的目标相同",
  );
});

test("锁码带作用域后缀时按前缀识别", () => {
  for (const code of ["locked:dir", "locked:library", "locked:track"]) {
    assert.equal(
      organizeReasonLabel({ reason_code: code, reason: code }, identity),
      "被锁阻止",
      `${code} 不该把内部标识铺给用户`,
    );
  }
});

test("未知码与没有码时原样透传 reason", () => {
  assert.equal(
    organizeReasonLabel({ reason_code: "policy:unmapped", reason: "Access is denied" }, identity),
    "Access is denied",
  );
  // 原型链上的属性不是原因码
  assert.equal(
    organizeReasonLabel({ reason_code: "toString", reason: "原始原因" }, identity),
    "原始原因",
  );
  assert.equal(organizeReasonLabel({ reason: "Access is denied" }, identity), "Access is denied");
  assert.equal(organizeReasonLabel({ reason_code: null, reason: null }, identity), "");
  assert.equal(organizeReasonLabel({}, identity), "");
});

test("整理页的每个原因键都有英文与繁体译文", async () => {
  const { EN } = await import("../src/i18n/dict.en.ts");
  const { ZH_HANT } = await import("../src/i18n/dict.zh-hant.ts");
  for (const key of ORGANIZE_REASON_KEYS) {
    assert.ok(EN[key], `EN 缺 ${key}`);
    assert.ok(ZH_HANT[key], `ZH_HANT 缺 ${key}`);
  }
  for (const [code, key] of Object.entries(ORGANIZE_REASON_KEY)) {
    assert.ok(
      ORGANIZE_REASON_KEYS.includes(key),
      `${code} 的键 ${key} 要进 ORGANIZE_REASON_KEYS`,
    );
  }
});
