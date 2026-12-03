import test from "node:test";
import assert from "node:assert/strict";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MobileActionBar } from "../src/components/MobileActionBar.ts";

/**
 * #216 缺口 2：≤900px 的固定底部动作栏。
 *
 * OL-30 在浏览器里断言 `data-testid="mobile-action-bar"` 存在且随档位显隐；
 * 这里断言**同一个元素**在源码里确实会被渲染出来（组件层，不依赖 BASE/浏览器），
 * 这样「CSS 里有 .mbar、JSX 里没有」这个缺口不会只能靠 E2E 才发现。
 *
 * 显隐由 CSS 媒体查询决定（`.mbar` 默认 display:none，≤900px 变 flex），
 * 组件不读视口宽度——所以这里只断言结构与无障碍名字，不断言样式。
 */

const render = (props) => renderToStaticMarkup(createElement(MobileActionBar, props));

test("动作栏渲染 .mbar 元素并带 OL-30 要求的 testid", () => {
  const html = render({ children: "x" });
  assert.match(html, /class="mbar"/, "应复用 responsive.css 的 .mbar 样式");
  assert.match(html, /data-testid="mobile-action-bar"/, "OL-30 按 testid 断言");
});

test("动作栏承载页面给的动作（按钮原样渲染）", () => {
  const html = render({
    label: "Review actions",
    children: [
      createElement("button", { key: "a", className: "btn", "data-testid": "mbar-accept" }, "Accept"),
      createElement("button", { key: "s", className: "btn", "data-testid": "mbar-skip" }, "Skip"),
    ],
  });
  assert.match(html, /data-testid="mbar-accept"/);
  assert.match(html, /data-testid="mbar-skip"/);
  assert.match(html, />Accept</);
  assert.match(html, />Skip</);
});

test("给了名字就是 toolbar（读屏不念成一串孤立按钮）", () => {
  const html = render({ label: "Review actions", children: "x" });
  assert.match(html, /role="toolbar"/);
  assert.match(html, /aria-label="Review actions"/);
});

test("没给名字时不渲染空的 aria-label", () => {
  const html = render({ children: "x" });
  assert.doesNotMatch(html, /aria-label/);
  assert.doesNotMatch(html, /role="toolbar"/);
});
