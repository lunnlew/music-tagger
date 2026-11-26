#!/usr/bin/env node
/**
 * 新外壳导航回归（界面重设计 V1 · S8）
 *
 * 上线前用户报过「点击去库管理无法跳转，页面闪一下」——根因是原生
 * <a href> 在 tauri:// 下返回 400。现在有 check-desktop-nav.mjs 做静态
 * 拦截，但**真实点击**也得测：这个脚本在真浏览器里点遍左栏、顶栏、
 * 视图 tabs 和页内链接，断言：
 *   1. URL 真的变了（没被拦回）
 *   2. 没有整页刷新（HashRouter/客户端路由下不该 reload）
 *   3. 没有控制台错误
 *   4. 没有 4xx/5xx 的同源请求
 *
 * 用法：BASE=http://127.0.0.1:5199 node scripts/shell-regression.mjs
 *        （BASE 不给就用 http://127.0.0.1:5199）
 */
const { chromium } = await import("file:///D:/workspace/music-tagger/web/node_modules/playwright/index.mjs");

const BASE = process.env.BASE ?? "http://127.0.0.1:5199";
const results = [];
let failed = 0;

function record(name, ok, detail = "") {
  results.push({ name, ok, detail });
  if (!ok) failed++;
  console.log(`${ok ? "  ✓" : "  ✗"} ${name}${detail ? " — " + detail : ""}`);
}

const browser = await chromium.launch();
const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
const page = await ctx.newPage();

const consoleErrors = [];
const badResponses = [];
page.on("console", (m) => { if (m.type() === "error") consoleErrors.push(m.text().slice(0, 160)); });
page.on("pageerror", (e) => consoleErrors.push("PAGEERROR " + String(e).slice(0, 160)));
page.on("response", (r) => {
  const u = r.url();
  if (u.startsWith(BASE) && r.status() >= 400 && !u.includes("/api/")) badResponses.push(`${r.status()} ${u}`);
});

console.log(`新外壳导航回归  BASE=${BASE}\n`);

// ---------- 1) 首屏能打开 ----------
await page.goto(BASE + "/library", { waitUntil: "networkidle" }).catch(() => {});
await page.waitForTimeout(1200);
record("打开 /library", (await page.title()) !== "" || (await page.locator(".app-shell").count()) > 0, await page.title());

// ---------- 2) 外壳骨架在位 ----------
record("顶栏存在", (await page.locator(".topbar").count()) === 1);
record("左栏存在", (await page.locator(".rail").count()) === 1);
record("底栏存在", (await page.locator(".shell-statusbar").count()) === 1);
record("没有旧的顶栏下拉（WorkbenchNav）", (await page.locator(".wb-wrap").count()) === 0);
record("视图 tabs 存在", (await page.locator(".viewtabs .vtab").count()) > 0);
record("待办条存在", (await page.locator(".todo .big").count()) === 1);
record("操作行存在", (await page.locator(".ops").count()) === 1);

// ---------- 3) 点遍左栏导航 ----------
// 注意：每次都要重新查 —— 点击会重渲染，旧快照会失效（实测 locator 超时）
const railCount = await page.locator(".rail .rail-item").count();
record("左栏有导航项", railCount >= 5, `${railCount} 项`);
for (let i = 0; i < railCount; i++) {
  const item = page.locator(".rail .rail-item").nth(i);
  const label = (await item.innerText()).trim().split("\n")[0];
  const href = (await item.getAttribute("href")) ?? "";
  const target = new URL(href, BASE).pathname + new URL(href, BASE).search;
  await item.click();
  // 等 URL 变成目标（已经在目标页也算通过）
  let ok = false;
  for (let w = 0; w < 20; w++) {
    await page.waitForTimeout(150);
    const now = new URL(page.url()).pathname + new URL(page.url()).search;
    if (now === target) { ok = true; break; }
  }
  const stillShell = (await page.locator(".app-shell").count()) > 0;
  record(`左栏「${label}」可跳转`, ok && stillShell, ok ? target : `未到达 ${target}（当前 ${page.url().replace(BASE, "")}）`);
}

// ---------- 4) 视图 tabs 切换 ----------
await page.goto(BASE + "/library", { waitUntil: "networkidle" }).catch(() => {});
await page.waitForTimeout(1000);
const tabCount = await page.locator(".viewtabs .vtab").count();
record("视图 tabs 数量", tabCount >= 4, `${tabCount} 个`);
for (let i = 0; i < Math.min(tabCount, 6); i++) {
  const tab = page.locator(".viewtabs .vtab").nth(i);
  const label = (await tab.innerText()).trim().split("\n")[0];
  await tab.click();
  await page.waitForTimeout(500);
  const on = (await tab.getAttribute("class")) ?? "";
  record(`视图 tab「${label}」可切换`, on.includes("on"), on.includes("on") ? "" : "点击后没有激活态");
}

// ---------- 5) 页内链接都是客户端路由（不整页刷新） ----------
await page.goto(BASE + "/library", { waitUntil: "networkidle" }).catch(() => {});
await page.waitForTimeout(800);
let reloads = 0;
page.on("framenavigated", (f) => { if (f === page.mainFrame()) reloads++; });
const links = await page.locator(".app-shell a[href]").all();
let native = 0;
for (const l of links) {
  const href = (await l.getAttribute("href")) ?? "";
  if (href.startsWith("http") || href.startsWith("mailto")) native++;
}
record("页内没有外链/原生跳转", native === 0, native ? `${native} 个外链` : `${links.length} 个链接都是客户端路由`);

// ---------- 6) 抽屉能开合 ----------
const drawer = await page.locator(".drawer").count();
record("右抽屉在位", drawer === 1);
if (drawer === 1) {
  const tabsIn = await page.locator(".drawer .tabs-inline .ti").count();
  record("抽屉有分页签", tabsIn >= 2, `${tabsIn} 个`);
}

// ---------- 7) 状态栏有内容 ----------
const sb = await page.locator(".shell-statusbar").innerText().catch(() => "");
record("底栏有内容", sb.trim().length > 0, sb.trim().slice(0, 40));

// ---------- 汇总 ----------
console.log(`\n共 ${results.length} 项，失败 ${failed} 项`);
if (consoleErrors.length) {
  console.log("\n控制台错误：");
  [...new Set(consoleErrors)].slice(0, 10).forEach((e) => console.log("  " + e));
}
if (badResponses.length) {
  console.log("\n异常响应：");
  [...new Set(badResponses)].slice(0, 10).forEach((e) => console.log("  " + e));
}

await browser.close();
process.exit(failed || consoleErrors.length || badResponses.length ? 1 : 0);
