import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

// R154（#154 裁决，选项 1「分组优先」）—— 复核队列聚合保持按专辑分桶的行为不变，
// 但旧模块注释里「所以不破坏风险序」一句对跨组并不成立（同专辑在别组之后再次出现
// 时会被并回原组，低危项可能排到高危项之前）。此守卫锁定新注释口径：必须写明
// 「分组优先」与「跨组不保证严格全局风险序」，且「不破坏风险序」不得复活。

const source = readFileSync(
  new URL("../src/features/review/groupProposals.ts", import.meta.url),
  "utf8",
);

test("groupProposals comment documents the accepted #154 分组优先 tradeoff", () => {
  assert.ok(
    source.includes("分组优先"),
    "groupProposals.ts 注释必须写明「分组优先」（#154 裁决，选项 1）",
  );
  assert.ok(
    source.includes("跨组不保证严格全局风险序"),
    "groupProposals.ts 注释必须写明「跨组不保证严格全局风险序」",
  );
  assert.ok(
    !source.includes("不破坏风险序"),
    "groupProposals.ts 不得再出现「不破坏风险序」——该说法对跨组不成立（#154 已裁决）",
  );
});
