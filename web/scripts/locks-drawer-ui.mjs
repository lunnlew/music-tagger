import { chromium } from "playwright";

const B = "http://127.0.0.1:8093";
let failed = 0;
const check = (ok, label, extra = "") => {
  if (!ok) failed++;
  console.log(`${ok ? "PASS" : "FAIL"} ${label}${extra ? ` (${extra})` : ""}`);
};

// 重新造 3 把锁，保证起点确定
const j = (r) => r.text().then((t) => { try { return JSON.parse(t); } catch { return t; } });
const all0 = await fetch(B + "/api/locks").then(j);
for (const l of all0.items || []) {
  await fetch(B + "/api/locks/" + l.id + "/release", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ owner: l.owner }),
  });
}
for (const [scope, key] of [["library", "1"], ["track", "6"], ["field", "6:artist"]]) {
  await fetch(B + "/api/locks", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ kind: "business", scope, target_key: key, owner: "demo" }),
  });
}

const browser = await chromium.launch({ headless: true });
const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
const page = await ctx.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(String(e)));
page.on("console", (m) => { if (m.type() === "error") errors.push(m.text()); });

await page.goto(B + "/library", { waitUntil: "networkidle" });
await page.waitForTimeout(1500);

// 入口数字：没打开抽屉时就应该是 3
const locksPill = page.locator(".job-drawer").nth(1).locator(".job-pill");
const pillText = (await locksPill.textContent())?.trim() || "";
check(/3/.test(pillText), "入口直接显示锁数量", pillText);

await locksPill.click();
await page.waitForTimeout(900);

const drawer = page.locator(".job-drawer").nth(1);
const panel = drawer.locator(".job-panel");
check((await panel.count()) > 0, "抽屉已打开");

const heads = await panel.locator(".job-panel-head b").textContent();
check(/Lock/i.test(heads || ""), "标题正确", heads || "");

const rows = panel.locator("div[style*='dashed']");
check((await rows.count()) === 3, "列出 3 把锁", `${await rows.count()} 把`);

const text = await panel.innerText();
check(/Library|库/.test(text) && /Track|曲目/.test(text) && /Field|字段/.test(text),
  "三种 scope 都在", text.replace(/\n/g, " | ").slice(0, 90));
check(/artist/.test(text), "字段锁带字段名");

// 按「字段」筛选
const chips = panel.locator(".chip");
const chipTexts = [];
for (let i = 0; i < await chips.count(); i++) chipTexts.push((await chips.nth(i).textContent())?.trim());
const fieldIdx = chipTexts.findIndex((c) => /Field|字段/.test(c || ""));
check(fieldIdx >= 0, "有「字段」筛选", chipTexts.join("/"));
await chips.nth(fieldIdx).click();
await page.waitForTimeout(500);
check((await panel.locator("div[style*='dashed']").count()) === 1, "筛选后只剩 1 把");

// 释放
await panel.locator("button", { hasText: /Release|释放/ }).first().click();
await page.waitForTimeout(1000);
const after = await fetch(B + "/api/locks").then(j);
check((after.items || []).filter((l) => l.scope === "field").length === 0, "释放成功");

// 清理
for (const l of after.items || []) {
  await fetch(B + "/api/locks/" + l.id + "/release", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ owner: l.owner }),
  });
}

console.log("控制台错误:", errors.length ? errors.slice(0, 2).join(" | ") : "无");
await browser.close();
console.log(failed === 0 ? "\n全部通过" : `\n${failed} 项失败`);
process.exit(failed === 0 ? 0 : 1);
