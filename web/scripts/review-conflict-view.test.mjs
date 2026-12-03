import test from "node:test";
import assert from "node:assert/strict";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { ConflictAlternatives } from "../src/features/review/ConflictAlternatives.ts";

/**
 * #99 窄切片：复核抽屉里真的把备选来源渲染出来（不是只把数据留在 payload）。
 *
 * 只断言渲染结果里出现的来源与值；没有备选时什么都不渲染，
 * 否则每个字段下面都会重复一遍同样的值。
 * 「同值备选要滤掉」由 `review-conflict.test.mjs` 的 `conflictingAlternatives` 用例钉住。
 */

const render = (alternatives, field = "title") =>
  renderToStaticMarkup(
    createElement(ConflictAlternatives, { alternatives, field, label: "候选 / 来源" }),
  );

test("渲染备选来源与值，挂稳定 testid 供复核页 / E2E 断言", () => {
  const html = render([{ source: "discogs", value: "另一个标题" }]);
  assert.match(html, /data-testid="review-conflict-alt-title"/);
  assert.match(html, /discogs/);
  assert.match(html, /另一个标题/);
});

test("多个备选都渲染，且带来源标签", () => {
  const html = render([
    { source: "discogs", value: "另一个标题" },
    { source: "qq", value: "又一个标题" },
  ]);
  assert.match(html, /discogs/);
  assert.match(html, /qq/);
  assert.match(html, /又一个标题/);
});

test("没有备选时什么都不渲染（单源建议不改变界面）", () => {
  assert.equal(render([]), "");
});
