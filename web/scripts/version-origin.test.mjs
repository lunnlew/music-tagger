import test from "node:test";
import assert from "node:assert/strict";
import { versionOrigin } from "../src/features/history/versionOrigin.ts";

/** 中文是源语言：identity t 直接返回 i18n key，便于断言映射到的中文键。 */
const identity = (key, vars) => {
  if (vars === undefined) return key;
  return Object.entries(vars).reduce((acc, [k, v]) => acc.split(`{${k}}`).join(String(v)), key);
};

test("each write entry point gets its own label, not a blanket 手动编辑", () => {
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
  for (const [origin, label] of cases) {
    assert.equal(versionOrigin(origin, identity).text, label, `${origin} → ${label}`);
  }
});

test("null means the user edited fields by hand", () => {
  assert.equal(versionOrigin(null, identity).text, "手动编辑");
  assert.equal(versionOrigin(undefined, identity).text, "手动编辑");
  assert.equal(versionOrigin("", identity).text, "手动编辑");
});

test("revert keeps the version id in the label", () => {
  const out = versionOrigin("revert:42", identity);
  assert.equal(out.text, "回退自 V-42", "回退来源必须指出回到哪一版");
  assert.equal(out.tone, "pill-warn");
});

test("unknown source never claims to be a manual edit", () => {
  // 后端将来加了新来源时，界面不得把它标成「手动编辑」——
  // 那正是本单要修的现象（每条版本都显示手动编辑）。
  const out = versionOrigin("sidecar-export", identity);
  assert.notEqual(out.text, "手动编辑");
  assert.equal(out.text, "其他来源");
});

test("labels go through t(), never hardcoded", () => {
  const prefix = (key, vars) => {
    const base = `[en]${key}`;
    if (vars === undefined) return base;
    return Object.entries(vars).reduce((acc, [k, v]) => acc.split(`{${k}}`).join(String(v)), base);
  };
  assert.equal(versionOrigin("match", prefix).text, "[en]匹配写入");
  assert.equal(versionOrigin("revert:7", prefix).text, "[en]回退自 V-7");
});
