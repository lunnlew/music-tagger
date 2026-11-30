// F-56-2 (review:web/src/theme.ts:bug) — 跨标签页切主题后，设置页的主题分段按钮仍高亮旧值。
// theme.ts 的 bootTheme() 已监听 storage 并 applyTheme(getTheme())，但设置页用
// useState(() => getTheme()) 缓存了选中项，从未订阅 storage。这里做源码级守卫：
// 设置组件必须在 useEffect 内订阅 storage、按主题键刷新 state、卸载时退订。
// 与 scripts/check-color-scheme.mjs / accept-targets.test.mjs 一样只读源码，不引入依赖。
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const src = readFileSync(
  new URL("../src/features/settings/SettingsGeneralPage.tsx", import.meta.url),
  "utf8",
);

const hasStorageListener = (body) =>
  /addEventListener(?:\?\.)?\(\s*["']storage["']/.test(body);

// 取出所有 `useEffect(() => { ... }, [deps])` 的 body，定位订阅 storage 的那一个。
const effectBodies = [
  ...src.matchAll(/useEffect\(\s*\(\)\s*=>\s*\{([\s\S]*?)\}\s*,\s*\[([^\]]*)\]\s*\)/g),
].map((m) => m[1]);
const storageEffectBody = effectBodies.find(hasStorageListener) ?? "";

test("settings page subscribes to storage from inside a useEffect", () => {
  assert.match(src, /\buseEffect\s*\(/, "SettingsGeneralPage.tsx 必须已有 useEffect 钩子");
  assert.ok(
    storageEffectBody,
    "必须存在一个 useEffect，其回调体中调用 addEventListener(\"storage\", ...)",
  );
});

test("storage listener refreshes theme state on mt.theme or cleared storage", () => {
  assert.ok(
    storageEffectBody,
    "先要有订阅 storage 的 useEffect（见上一条守卫），才能校验键过滤与 state 刷新",
  );
  assert.match(
    storageEffectBody,
    /\be\.key\s*===\s*["']mt\.theme["']/,
    "监听器必须按 e.key === \"mt.theme\" 过滤",
  );
  assert.match(
    storageEffectBody,
    /\be\.key\s*===\s*null/,
    "监听器必须处理 storage.clear() 的 null key（等价于主题被清空）",
  );
  assert.match(
    storageEffectBody,
    /setThemeState\(\s*getTheme\(\)\s*\)/,
    "监听器必须调用 setThemeState(getTheme()) 让分段按钮跟随跨标签页变化",
  );
});

test("storage effect returns a cleanup that removes the listener on unmount", () => {
  assert.ok(
    storageEffectBody,
    "先要有订阅 storage 的 useEffect（见上一条守卫），才能校验退订",
  );
  assert.match(
    storageEffectBody,
    /return\s*(?:\(\)\s*)?=>/,
    "useEffect 必须返回清理函数",
  );
  assert.match(
    storageEffectBody,
    /removeEventListener\(\s*["']storage["']/,
    "清理函数必须调用 removeEventListener(\"storage\", ...)",
  );
});
