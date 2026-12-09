import test from "node:test";
import assert from "node:assert/strict";
import { timelineOrigin } from "../src/features/history/versionOrigin.ts";

/**
 * #960：全库写入时间线（`GET /api/versions`）的来源徽标。
 *
 * 那个接口的 `actor` 只回答「谁确认的」（`source_of()` 只会给 `user` / `policy` / `import`），
 * 真实动作来源在 `reason` 里。页面早先把 `actor` 当来源码 ⇒ 每一行都落到「其他来源」。
 * 这里只断言映射（纯函数），页面接线由人工核对 diff。
 */

/** 中文是源语言：identity t 直接返回 i18n key，便于断言映射到的中文键。 */
const identity = (key, vars) => {
  if (vars === undefined) return key;
  return Object.entries(vars).reduce((acc, [k, v]) => acc.split(`{${k}}`).join(String(v)), key);
};

test("reason carries the real action source, not actor", () => {
  const cases = [
    ["match", "匹配写入"],
    ["scrape", "匹配写入"],
    ["scrape-batch", "批量刮削"],
    ["review", "复核接受"],
    ["encoding", "编码修复"],
    ["import", "导入"],
    ["batch", "批量操作"],
    ["name-to-tag", "按文件名补全"],
    ["write-file", "写入文件"],
  ];
  for (const [reason, label] of cases) {
    assert.equal(
      timelineOrigin("user", reason, identity).text,
      label,
      `reason=${reason} → ${label}`,
    );
  }
});

test("revert keeps the version id in the label", () => {
  const out = timelineOrigin("user", "revert:42", identity);
  assert.equal(out.text, "回退自 V-42");
  assert.equal(out.tone, "pill-warn");
});

test("默认写入码与空来源都按「手动编辑」", () => {
  // patches.rs：没有动作来源时 commit_log.reason 写 "api-patch"。
  assert.equal(timelineOrigin("user", "api-patch", identity).text, "手动编辑");
  assert.equal(timelineOrigin("user", null, identity).text, "手动编辑");
  assert.equal(timelineOrigin("user", "", identity).text, "手动编辑");
  assert.equal(timelineOrigin("user", "   ", identity).text, "手动编辑");
  // 老数据：没有 commit 行 ⇒ actor 与 reason 都是 null
  assert.equal(timelineOrigin(null, null, identity).text, "手动编辑");
});

test("没有 reason 时按 actor 兜底：import 仍是「导入」", () => {
  assert.equal(timelineOrigin("import", null, identity).text, "导入");
  assert.equal(timelineOrigin("import", "api-patch", identity).text, "导入");
});

test("policy 自动写入靠 reason 才能说出「匹配写入」", () => {
  // 只给 actor 的话映射表里没有 policy ⇒ 只能是兜底词，这正是 #960 要修的现象。
  assert.equal(timelineOrigin("policy", "scrape", identity).text, "匹配写入");
});

test("unknown source never claims to be a manual edit", () => {
  const out = timelineOrigin("user", "sidecar-export", identity);
  assert.notEqual(out.text, "手动编辑");
  assert.equal(out.text, "其他来源");
});

test("labels go through t(), never hardcoded", () => {
  const prefix = (key, vars) => {
    const base = `[en]${key}`;
    if (vars === undefined) return base;
    return Object.entries(vars).reduce((acc, [k, v]) => acc.split(`{${k}}`).join(String(v)), base);
  };
  assert.equal(timelineOrigin("user", "match", prefix).text, "[en]匹配写入");
  assert.equal(timelineOrigin("user", "revert:7", prefix).text, "[en]回退自 V-7");
  assert.equal(timelineOrigin("user", "api-patch", prefix).text, "[en]手动编辑");
});
