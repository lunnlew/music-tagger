// 行为测试：曲库浏览视图渲染 bv-* 卡片化皮肤（替换旧 AST 守卫 browse-dead-css-guard.test.mjs）。
//
// testing.md §7 第 5 步：旧守卫解析 CSS 选择器与组件源码，断言「旧 .artist-list /
// .artist-row / .browse-foot 类名已死、新的 bv-* 皮肤还在」，是 change-detector test
// （断言源码文本，不是断言渲染行为）。这里改成渲染真实 BrowseView 组件，
// 断言渲染出的 HTML 里出现 bv-* 皮肤类名、且不出现旧浏览视图类名——纯行为断言。
//
// 注：knip 是「未使用文件 / 导出 / 依赖」级别的死代码工具，不做 CSS 类选择器级别的
// 死类检测（类名在文件内与其他活样式共存时 knip 无法判定），所以这里用渲染行为测试
// 覆盖「皮肤还在」这一事实，而不再锁死代码文本。
import test from "node:test";
import assert from "node:assert/strict";
import { register } from "tsx/esm/api";

register();

// jsdom 全局在 React import 前建立（t() 读 localStorage / navigator）。
const { JSDOM } = await import("jsdom");
const dom = new JSDOM("<!doctype html><html><body></body></html>", {
  url: "http://localhost/",
});
globalThis.window = dom.window;
globalThis.document = dom.window.document;
Object.defineProperty(globalThis, "navigator", {
  value: dom.window.navigator,
  configurable: true,
  writable: true,
});
globalThis.localStorage = dom.window.localStorage;
globalThis.HTMLElement = dom.window.HTMLElement;
globalThis.Node = dom.window.Node;
globalThis.Event = dom.window.Event;
globalThis.CustomEvent = dom.window.CustomEvent;
globalThis.MutationObserver = dom.window.MutationObserver;
globalThis.requestAnimationFrame = (cb) => setTimeout(cb, 0);
globalThis.cancelAnimationFrame = (id) => clearTimeout(id);

const { createElement } = await import("react");
const { renderToStaticMarkup } = await import("react-dom/server");
const { BrowseView } = await import("../src/features/library/BrowseView.tsx");

/** 渲染真实 BrowseView（纯展示组件，无 hooks），返回 HTML。 */
function renderBrowse(kind, items) {
  return renderToStaticMarkup(
    createElement(BrowseView, {
      kind,
      items,
      total: items.length,
      query: "",
      onQuery: () => {},
      onPick: () => {},
      lang: "zh-Hans",
    }),
  );
}

// 现代浏览视图皮肤：必须仍然渲染（反空洞断言：不是把皮肤删空才通过）。
const MODERN = ["bv-card", "bv-name", "bv-meta", "bv-foot", "bv-sep"];
// 旧浏览视图死类名：R117-L2 明确删除，不得回潮。
const LEGACY = ["artist-list", "artist-row", "artist-name", "artist-count", "artist-cov", "browse-foot"];

test("艺术家视图渲染 bv-* 卡片皮肤", () => {
  const html = renderBrowse("artists", [
    { name: "周杰伦", count: 42, scraped: 42, coverage: 1 },
  ]);
  for (const cls of MODERN) {
    assert.ok(html.includes(`"${cls}"`) || html.includes(`${cls} `), `艺术家视图应渲染 .${cls}`);
  }
  assert.ok(html.includes("bv-card"), "艺术家视图按卡片渲染");
});

test("专辑视图渲染 bv-* 卡片皮肤", () => {
  const html = renderBrowse("albums", [
    { name: "叶惠美", count: 10, scraped: 10, coverage: 0.9 },
  ]);
  assert.ok(html.includes("bv-card"), "专辑视图按卡片渲染");
  assert.ok(html.includes("bv-name"), "专辑视图渲染 bv-name");
});

test("文件夹视图渲染 bv-folder-* 皮肤（不渲染卡片）", () => {
  const html = renderBrowse("folders", [{ name: "FLAC", count: 300 }]);
  assert.ok(html.includes("bv-folder-row"), "文件夹视图按文件夹行渲染");
  assert.ok(!html.includes("bv-card"), "文件夹视图不渲染卡片");
});

test("旧浏览视图死类名不在任何渲染输出里（R117-L2 不回潮）", () => {
  for (const kind of ["artists", "albums", "folders"]) {
    const html = renderBrowse(kind, [{ name: "X", count: 1, coverage: 0.5 }]);
    for (const cls of LEGACY) {
      assert.ok(
        !html.includes(cls),
        `${kind} 视图不得出现旧类名 .${cls}（R117-L2 已删除，不得回潮）`,
      );
    }
  }
});

test("空列表不渲染任何条目（bv-empty 占位）", () => {
  const html = renderBrowse("artists", []);
  assert.ok(html.includes("bv-empty"), "空列表应渲染 bv-empty 占位");
  assert.ok(!html.includes("bv-card"), "空列表不得出现卡片");
});
