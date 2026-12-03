import { createElement, type ReactNode } from "react";

/**
 * ≤900px 的固定底部动作栏（设计稿里的 `.mbar`）。
 *
 * 为什么用 `createElement` 而不是 JSX：这个组件的唯一职责是「把页面给的一组动作
 * 放进固定底栏并挂上 testid」，它必须能在 `node --test` 里被断言（`web/scripts/**`），
 * 而 node 的类型剥离不认识 `.tsx`。用 `.ts` + `createElement` 后，
 * `web/scripts/mobile-action-bar.test.mjs` 可以直接 `renderToStaticMarkup` 断言
 * 元素与 testid 存在——OL-30 的「移动端动作栏」子项因此在本地就有可跑的对应物。
 *
 * 样式：`web/src/styles/responsive.css` 的 `.mbar`（`display:none`，≤900px 变 `flex`），
 * 以及 `.mbar ~ .statusbar`（底栏在手机上保留状态栏）。所以这个元素必须是
 * `.shell-statusbar` 的**前一个兄弟节点**——`AppShell` 负责这个位置。
 */
export function MobileActionBar({ label, children }: { label?: string; children?: ReactNode }) {
  return createElement(
    "div",
    {
      className: "mbar",
      "data-testid": "mobile-action-bar",
      // 动作条本身不是导航：给读屏一个名字，别念成一串孤立按钮
      ...(label ? { role: "toolbar", "aria-label": label } : {}),
    },
    children,
  );
}
