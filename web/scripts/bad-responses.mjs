import { chromium } from "playwright";
const BASE = "http://127.0.0.1:8083";
const browser = await chromium.launch();
const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
const page = await ctx.newPage();
const bad = [];
page.on("response", (r) => { if (r.status() >= 400) bad.push({ status: r.status(), url: r.url().replace(BASE, ""), method: r.request().method() }); });
await page.addInitScript(() => { if (!localStorage.getItem("mt.lang")) localStorage.setItem("mt.lang", "en"); });
await page.goto(BASE + "/login", { waitUntil: "networkidle" });
await page.fill("input[type='password']", "music");
await page.click("button:has-text('Sign in')");
await page.waitForTimeout(2000);
for (const r of ["/library", "/track/6", "/match?track=6", "/review", "/jobs", "/import", "/export", "/settings", "/plugins/x"]) {
  await page.goto(BASE + r, { waitUntil: "networkidle" });
  await page.waitForTimeout(800);
}
await browser.close();
console.log(JSON.stringify(bad, null, 1));
