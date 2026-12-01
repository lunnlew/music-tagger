import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { riskText } from "../src/features/review/riskText.ts";

/**
 * #11 AC3「队列条 / 复核页展示 risk 数值」的确定性覆盖。
 *
 * 两处徽标原本各自内联 `Math.round(risk * 100)`：数值确实渲染了，但没有测试
 * 钉住「哪一档 risk 渲染成什么文本」。这里把口径收进纯函数 riskText()，
 * 用不同风险值断言渲染差异，再用结构守卫确认两个组件真的把各自条目的 risk
 * 喂给它（防止退回内联常量 / Math.round）。
 */

test("riskText renders the rounded percentage text for distinct risk values", () => {
  const cases = [
    [0, "0"],
    [0.07, "7"],
    [0.42, "42"],
    [1, "100"],
  ];
  for (const [risk, expected] of cases) {
    assert.equal(riskText(risk), expected, `risk=${risk} 应渲染为 ${expected}`);
  }
  // 不同风险值必须得到不同文本，而不是同一串常量。
  assert.equal(
    new Set(cases.map(([risk]) => riskText(risk))).size,
    cases.length,
    "0 / 7 / 42 / 100 必须是四种不同文本",
  );
});

test("riskText keeps the existing Math.round half-up rounding", () => {
  // 口径以改动前的 Math.round(risk * 100) 为准，不在这里调整舍入规则。
  assert.equal(riskText(0.424), "42");
  assert.equal(riskText(0.425), "43", "既有 Math.round(0.425 * 100) === 43");
  assert.equal(riskText(0.426), "43");
  assert.equal(riskText(0.125), "13");
  assert.equal(riskText(0.0004), "0");
  assert.equal(riskText(0.999), "100");
});

test("riskText keeps the existing rendering for non-finite input", () => {
  // 既有 JSX 直接渲染 Math.round(...) 的结果：NaN → "NaN"，Infinity → "Infinity"。
  // 这里只钉住既有行为，不新增兜底文案（那会变成新的产品口径）。
  assert.equal(riskText(NaN), "NaN");
  assert.equal(riskText(Infinity), "Infinity");
  assert.equal(riskText(-Infinity), "-Infinity");
});

/** 取标记附近的一段源码，避免整文件匹配把无关调用算进来。 */
function windowAround(src, marker, radius) {
  const at = src.indexOf(marker);
  assert.ok(at >= 0, `找不到结构标记 ${marker}`);
  return src.slice(Math.max(0, at - radius), at + marker.length + radius);
}

test("review page and queue bar both render each item's risk through riskText", () => {
  const reviewSrc = readFileSync(
    new URL("../src/features/review/ReviewPage.tsx", import.meta.url),
    "utf8",
  );
  const queueSrc = readFileSync(
    new URL("../src/features/library/QueueBar.tsx", import.meta.url),
    "utf8",
  );

  const reviewWindow = windowAround(reviewSrc, "rv-risk", 400);
  assert.match(
    reviewWindow,
    /riskText\(\s*item\.risk\s*\)/,
    "复核页风险徽标必须用条目自己的 item.risk 调 riskText（改成常量即视为回归）",
  );
  assert.doesNotMatch(
    reviewWindow,
    /Math\.round\(\s*item\.risk/,
    "复核页不得再内联 Math.round 绕开纯函数",
  );

  const queueWindow = windowAround(queueSrc, 't("风险")', 400);
  assert.match(
    queueWindow,
    /riskText\(\s*cur\.risk\s*\)/,
    "队列条风险徽标必须用当前条目的 cur.risk 调 riskText（改成常量即视为回归）",
  );
  assert.doesNotMatch(
    queueWindow,
    /Math\.round\(\s*cur\.risk/,
    "队列条不得再内联 Math.round 绕开纯函数",
  );

  for (const [name, src] of [
    ["ReviewPage.tsx", reviewSrc],
    ["QueueBar.tsx", queueSrc],
  ]) {
    assert.match(
      src,
      /import\s*\{\s*riskText\s*\}\s*from\s*"[^"]*riskText"/,
      `${name} 必须从 riskText 模块导入展示函数`,
    );
  }
});
