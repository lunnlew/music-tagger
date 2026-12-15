// finding F-56-1 (review:web/index.html:bug): FOUC 内联脚本把 null 主题的
// data-theme 设为 dark，却把 meta[name=color-scheme] 设成 "light dark"。
// getTheme() 的缺省是 dark，首帧的原生 UI 必须和它一致，否则浅色偏好系统上
// CSS 深色、滚动条/表单控件浅色，出现可见闪变。这里在 vm 里执行真实内联脚本，
// 直接断言两种真值同步，避免只做源码字符串匹配。
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";

const html = readFileSync(new URL("../index.html", import.meta.url), "utf8");

// 取内联（无 src）脚本中包含主题逻辑的那一段，不执行 type=module 的入口。
const inlineScripts = [...html.matchAll(/<script(?![^>]*\bsrc=)[^>]*>([\s\S]*?)<\/script>/gi)].map(
  (m) => m[1],
);
const foucScript = inlineScripts.find(
  (body) => body.includes("mt.theme") && body.includes("color-scheme"),
);
assert.ok(foucScript, "index.html 必须包含同步主题与 color-scheme 的 FOUC 内联脚本");

function runFouc(storedTheme, prefersDark, storedSkin = null) {
  const meta = { content: "light dark" }; // 静态 <meta> 的初值
  const dataset = {};
  const context = vm.createContext({
    console,
    localStorage: {
      getItem: (key) => {
        if (key === "mt.theme") return storedTheme;
        if (key === "mt.skin") return storedSkin;
        assert.fail(`unexpected localStorage key: ${key}`);
      },
    },
    matchMedia: (query) => {
      assert.equal(query, "(prefers-color-scheme: dark)");
      return { matches: Boolean(prefersDark) };
    },
    document: {
      documentElement: { dataset },
      querySelector: (selector) => {
        assert.equal(selector, 'meta[name="color-scheme"]');
        return meta;
      },
    },
  });
  vm.runInContext(foucScript, context, { filename: "index.html<inline-theme-script>" });
  return { theme: dataset.theme, skin: dataset.skin, colorScheme: meta.content };
}

test("null theme + light preference defaults to dark in both CSS and native UI", () => {
  assert.deepEqual(runFouc(null, false), {
    theme: "dark",
    skin: "yuebai",
    colorScheme: "dark",
  });
});

test("system theme + dark preference follows the system in both places", () => {
  assert.deepEqual(runFouc("system", true), {
    theme: "dark",
    skin: "yuebai",
    colorScheme: "light dark",
  });
});

test("explicit light theme stays light in both places", () => {
  assert.deepEqual(runFouc("light", true), {
    theme: "light",
    skin: "yuebai",
    colorScheme: "light",
  });
});

test("explicit dark theme stays dark in both places", () => {
  assert.deepEqual(runFouc("dark", false), {
    theme: "dark",
    skin: "yuebai",
    colorScheme: "dark",
  });
});

test("invalid stored theme falls back to dark like getTheme()", () => {
  assert.deepEqual(runFouc("bogus", false), {
    theme: "dark",
    skin: "yuebai",
    colorScheme: "dark",
  });
});

test("valid stored skin is applied before first paint", () => {
  assert.deepEqual(runFouc("light", false, "xuanzhi"), {
    theme: "light",
    skin: "xuanzhi",
    colorScheme: "light",
  });
});

test("invalid stored skin falls back to the default skin like getSkin()", () => {
  assert.deepEqual(runFouc("light", false, "bogus"), {
    theme: "light",
    skin: "yuebai",
    colorScheme: "light",
  });
});
