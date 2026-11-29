import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

// R55-6 / #201：PR #188 把生产 release 缓存键从 mb.release.<fnv> 迁到
// mb.release.v2.<fnv>；docs/design/scrape-accuracy-speed.md:252 仍写旧键。
// 照 node-version-doc.test.mjs / u3-doc-sync.test.mjs 的「读文档 → 断言事实」模式：
// 文档回退到 v1 口径时 npm test 立刻变红。

const doc = readFileSync(
  new URL("../../docs/design/scrape-accuracy-speed.md", import.meta.url),
  "utf8",
);

const lines = doc.split(/\r?\n/);
// 活跃缓存键说明行：同时含「键」「mb.release」「30 天 TTL」的那一行。
// v1 历史说明另起一行，故不会被误选为活跃键行。
const activeKeyLine = lines.find(
  (l) => l.includes("键") && l.includes("mb.release") && l.includes("30 天"),
);

test("active release cache key is documented as mb.release.v2.<fnv>", () => {
  assert.ok(activeKeyLine, "须保留专辑级 release 缓存键的说明行");
  assert.match(
    activeKeyLine,
    /mb\.release\.v2\.<fnv>/,
    "活跃缓存键须写成 mb.release.v2.<fnv>（PR #188 起的生产口径）",
  );
});

test("active release cache key line no longer claims mb.release.<fnv>", () => {
  assert.ok(activeKeyLine, "须保留专辑级 release 缓存键的说明行");
  assert.doesNotMatch(
    activeKeyLine,
    /mb\.release\.<fnv>/,
    "活跃键所在行不得再把 mb.release.<fnv> 写成有效缓存键",
  );
});

test("v1 key is documented as historical only and no longer read", () => {
  assert.match(
    doc,
    /mb\.release\.<fnv>[^\n]*(历史|不再读取|不再读)/,
    "须注明 v1 键仅为历史遗留、现已不再读取",
  );
});
