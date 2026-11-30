import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

// R47-F129-2：acceptHigh 的目标经 selectHighConfidence 收窄为
// 「有实质改动 + 未处理 + 置信度 ≥90%」。目标为空时也可能存在 ≥90% 的项，
// 只是它们已被处理或没有实质改动；旧文案「当前队列里没有置信度 ≥90% 的项」
// 在这些情况下是错的。提示应说明「没有可接受的项」。
test("acceptHigh empty-target message says there is nothing acceptable", () => {
  const src = readFileSync(
    new URL("../src/features/review/ReviewPage.tsx", import.meta.url),
    "utf8",
  );
  const acceptHigh = src.match(/const acceptHigh = async \(\) => \{[\s\S]*?\n  \};/);
  assert.ok(acceptHigh, "找到 acceptHigh 实现");

  const emptyMsg = acceptHigh[0].match(
    /if \(target\.length === 0\) \{\s*setMsg\(t\("([^"]*)"\)\)/,
  );
  assert.ok(emptyMsg, "找到 acceptHigh 的空目标提示");
  assert.match(emptyMsg[1], /可接受/, "空目标提示应说明「没有可接受的项」");
  assert.doesNotMatch(
    emptyMsg[1],
    /当前队列里没有置信度/,
    "不再声称队列里没有 ≥90% 的项（可能有但已处理 / 无实质改动）",
  );
});
