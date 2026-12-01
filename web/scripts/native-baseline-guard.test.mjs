import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

// R273-L1 —— group-proposals.test.mjs 里两处 parity 基准守卫逐字重复（PR #273 引入）：
// assert.equal(typeof Object.groupBy, "function", ...) 应抽成单一 helper 定义 + 两处调用。
// 照抄 u3-doc-sync.test.mjs 的「读源码 → 断言事实」模式，守卫结构而非行为。
// 调用点数随 parity 测试数量增长（新增 2^32-2 边界 parity 用例后为三处），helper 定义仍只允许一处。

const source = readFileSync(
  new URL("./group-proposals.test.mjs", import.meta.url),
  "utf8",
).replace(/\r\n/g, "\n");

const count = (pattern) => source.match(pattern)?.length ?? 0;

test("native baseline guard has exactly one helper definition", () => {
  assert.equal(
    count(/\bfunction\s+assertNativeBaseline\s*\(/g),
    1,
    "assertNativeBaseline 只能有一处定义（提取重复守卫）",
  );
});

test("native baseline guard is invoked at every parity guard site", () => {
  assert.equal(
    count(/\bassertNativeBaseline\s*\(\s*\)\s*;/g),
    3,
    "必须恰好三处 parity 测试调用 assertNativeBaseline()，不得多也不得少",
  );

  // 只数次数不够：调用被挪到基准计算之后、或多加在无关测试里，>=3 仍会是绿的。
  // 按 test( 分块，逐个确认计算原生基准的 parity 测试里，守卫都在基准之前。
  const parityBlocks = source
    .split(/(?=^test\()/m)
    .filter(
      (block) =>
        /\bassertNativeBaseline\s*\(\s*\)\s*;/.test(block) &&
        /^\s*const\s+(?:expected|native)\s*=/m.test(block),
    );

  assert.equal(
    parityBlocks.length,
    3,
    "三处计算原生基准（const expected / const native）的 parity 测试都必须调用 assertNativeBaseline()",
  );

  for (const block of parityBlocks) {
    const name = block.match(/^test\(\s*"([^"]+)"/)?.[1] ?? "未知测试";
    const guardLine = block.search(/^\s*assertNativeBaseline\s*\(\s*\)\s*;/m);
    const baselineLine = block.search(/^\s*const\s+(?:expected|native)\s*=/m);
    assert.ok(
      guardLine !== -1 && baselineLine !== -1 && guardLine < baselineLine,
      `${name}：assertNativeBaseline() 必须在原生基准计算（const expected / const native）之前调用，否则可能是 fallback 与 fallback 自比而假绿`,
    );
  }
});

test("duplicated inline Object.groupBy guard literal is gone", () => {
  assert.equal(
    count(/assert\.equal\(\n    typeof Object\.groupBy/g),
    0,
    "两处逐字重复的内联基准守卫必须合并进 helper，不得保留原样",
  );
});
