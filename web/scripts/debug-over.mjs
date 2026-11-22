import { chromium } from "playwright";
const BASE = "http://127.0.0.1:8087";
const browser = await chromium.launch();
const ctx = await browser.newContext({ viewport: { width: 768, height: 1024 } });
const page = await ctx.newPage();
await page.addInitScript(() => { if (!localStorage.getItem("mt.lang")) localStorage.setItem("mt.lang", "en"); });
await page.goto(BASE + "/login", { waitUntil: "networkidle" });
await page.fill("input[type='password']", "music");
await page.click("button:has-text('Sign in')");
await page.waitForTimeout(2000);
await page.goto(BASE + "/match?track=6", { waitUntil: "networkidle" });
await page.waitForTimeout(1400);
const info = await page.evaluate(() => {
  const vw = innerWidth;
  const over = [];
  for (const el of document.querySelectorAll("body *")) {
    const r = el.getBoundingClientRect();
    if (r.width === 0 || r.height === 0) continue;
    if (r.right > vw + 1) {
      over.push({ tag: el.tagName, cls: String(el.className).slice(0, 40), right: Math.round(r.right), w: Math.round(r.width), parent: el.parentElement?.className?.toString?.().slice(0, 40) });
    }
  }
  return { vw, over: over.slice(0, 10) };
});
console.log(JSON.stringify(info, null, 1));
await browser.close();