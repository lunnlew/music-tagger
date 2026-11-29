import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

// 遗留模式（legacy:js/copying-array-methods）：highFirst 排序曾用 [...list].sort()，
// 多分配一层浅拷贝。modern-web-guidance `js` 要求用 copying 方法 toSorted()。
const src = readFileSync(
  new URL("../src/features/review/ReviewPage.tsx", import.meta.url),
  "utf8",
);

test("high-confidence sort uses toSorted instead of [...list].sort", () => {
  assert.match(
    src,
    /list\.toSorted\(\(a, b\) => \(pct\(b\.score\) \?\? -1\) - \(pct\(a\.score\) \?\? -1\)\)/,
    "highFirst 排序应使用 list.toSorted(compareFn)",
  );
  assert.doesNotMatch(
    src,
    /\[\.\.\.list\]\.sort\(/,
    "不得再保留 [...list].sort() 的浅拷贝排序",
  );
});
