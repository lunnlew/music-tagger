/**
 * 迭代 10 / P1-6：「失败」chip 只能有一个入口。
 *
 * 修复前曲库页同屏两处「失败」：
 *   - ops 行按钮「失败 N · 重试」（带重试）；
 *   - 筛选菜单 / 已选 chip「只看失败」（带筛选）。
 * 两者功能重叠、用户分不清点哪个。现在失败是视图 tab 组里的一个 chip
 * （`viewtab-failed`，负责筛选），重试只在筛选激活后作为操作出现
 * （`retry-failed`），失败文案只在界面出现一次。
 *
 * 组件依赖 QueryClient / Router，纯静态守卫在这里断言接线（与仓库其它
 * 源码守卫同一做法）：旧的重复入口不得回来、重试必须跟随失败筛选。
 */
import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const LIBRARY_PAGE = path.join(SRC, "features", "library", "LibraryPage.tsx");

/** 去掉注释，避免守卫把说明文字当成界面实现。 */
function stripComments(src) {
  return src.replace(/\/\*[\s\S]*?\*\//g, "").replace(/(^|[^:])\/\/.*$/gm, "$1");
}

const page = stripComments(fs.readFileSync(LIBRARY_PAGE, "utf8"));

test("「失败」只有一个 chip 入口（viewtab-failed），旧的筛选菜单项与重试 chip 已移除", () => {
  assert.equal(
    (page.match(/data-testid="viewtab-failed"/g) ?? []).length,
    1,
    "失败筛选 chip 只能出现一次",
  );
  assert.ok(!page.includes("只看失败"), "旧的「只看失败」菜单项/重复 chip 必须移除");
  assert.ok(
    !page.includes('{t("失败")} {failedCount} · {t("重试", lang)}'),
    "旧的「失败 N · 重试」按钮必须移除（与筛选 chip 重叠）",
  );
  const chipAt = page.indexOf('data-testid="viewtab-failed"');
  const block = page.slice(chipAt, chipAt + 500);
  assert.ok(
    block.includes('setScrapeFilter(scrapeFilter === "failed" ? "" : "failed")'),
    "失败 chip 负责切换失败筛选",
  );
  assert.ok(block.includes('data-testid="badge-failed"'), "失败 chip 显示失败计数徽标");
});

test("重试入口保留且只有一处，只在失败筛选激活且确有待重试项时出现", () => {
  assert.equal(
    (page.match(/data-testid="retry-failed"/g) ?? []).length,
    1,
    "重试失败项入口只能出现一次",
  );
  const retryAt = page.indexOf('data-testid="retry-failed"');
  const before = page.slice(Math.max(0, retryAt - 200), retryAt);
  assert.ok(
    before.includes('scrapeFilter === "failed"'),
    "重试按钮必须跟随失败筛选激活（不再作为常驻「失败」chip 重复出现）",
  );
  assert.ok(before.includes("failedCount > 0"), "没有失败项时不渲染重试按钮");
  assert.ok(
    page.slice(retryAt, retryAt + 200).includes("retryFailed()"),
    "重试按钮必须接到 retryFailed 动作",
  );
});

test("合并后的重试文案在英文与繁体词典里都有条目", () => {
  for (const file of ["dict.en.ts", "dict.zh-hant.ts"]) {
    const dict = fs.readFileSync(path.join(SRC, "i18n", file), "utf8");
    assert.match(
      dict,
      /"重试失败项":\s*"[^"]+"/,
      `${file} 缺少「重试失败项」词条`,
    );
  }
});
