import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

// R46-F127-3 / R47-F129-3：web/scripts/*.test.mjs 直接 import .ts 源文件，
// 依赖 Node ≥22.6 原生剥类型；docs/SC9-DESKTOP.md 若只写「Node 20+」，
// Node 20 下 npm test 会 ERR_UNKNOWN_FILE_EXTENSION。此守卫确保文档明确
// 标出 npm test 的 Node ≥22.6 要求（dev/build 仍可 Node 20+）。
const doc = readFileSync(
  new URL("../../docs/SC9-DESKTOP.md", import.meta.url),
  "utf8",
);

test("SC9 desktop doc states Node >=22.6 requirement for npm test", () => {
  assert.match(doc, /22\.6/, "文档须写明 Node 22.6");
  assert.match(doc, /npm test/, "文档须提及 npm test");

  const line = doc
    .split(/\r?\n/)
    .find((l) => l.includes("22.6") && l.includes("npm test"));
  assert.ok(
    line,
    "须有同一行把 npm test 与 Node 22.6 关联起来（dev/build 的 Node 20+ 不足以运行测试）",
  );
});
