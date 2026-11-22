import { chromium } from "playwright";
const BASE = "http://127.0.0.1:8082";
const browser = await chromium.launch();
const ctx = await browser.newContext({ viewport: { width: 375, height: 667 } });
const page = await ctx.newPage();
await page.goto(BASE + "/login", { waitUntil: "networkidle" });
await page.fill("input[type='password']", "music");
await page.click("button:has-text('登录'), button:has-text('Sign in')");
await page.waitForTimeout(2000);
for (const route of ["/library", "/track/6", "/settings", "/import", "/settings-library"]) {
  await page.goto(BASE + route, { waitUntil: "networkidle" });
  await page.waitForTimeout(800);
  const off = await page.evaluate(() => {
    const vw = innerWidth, out = [];
    for (const el of document.querySelectorAll("body *")) {
      const r = el.getBoundingClientRect();
      if (r.width === 0 || r.height === 0) continue;
      if (r.right > vw + 2 || r.left < -2) out.push({ html: el.outerHTML.slice(0, 140), right: Math.round(r.right), left: Math.round(r.left), pos: getComputedStyle(el).position });
    }
    return out.slice(0, 6);
  });
  console.log("===", route);
  for (const o of off) console.log(o.left, o.right, o.html.replace(/\s+/g, " "));
}
await browser.close();
