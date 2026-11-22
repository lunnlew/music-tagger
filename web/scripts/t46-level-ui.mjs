import { chromium } from "playwright";
const BASE = "http://127.0.0.1:8088";
const browser = await chromium.launch();
const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
const page = await ctx.newPage();
await page.addInitScript(() => { if (!localStorage.getItem("mt.lang")) localStorage.setItem("mt.lang", "en"); });
await page.goto(BASE + "/login", { waitUntil: "networkidle" });
await page.fill("input[type='password']", "music");
await page.click("button:has-text('Sign in')");
await page.waitForTimeout(2000);
await page.goto(BASE + "/settings-library", { waitUntil: "networkidle" });
await page.waitForTimeout(1500);
const before = await page.evaluate(() => {
  const seg = document.querySelectorAll(".seg button");
  return Array.from(seg).map((b) => b.textContent.trim() + (b.className.includes("on") ? "*" : "")).join(" ");
});
await page.click(".seg button:has-text('L3')");
await page.waitForTimeout(1200);
const after = await page.evaluate(() => {
  const seg = document.querySelectorAll(".seg button");
  return Array.from(seg).map((b) => b.textContent.trim() + (b.className.includes("on") ? "*" : "")).join(" ");
});
console.log(JSON.stringify({ before, after }, null, 1));
await browser.close();
