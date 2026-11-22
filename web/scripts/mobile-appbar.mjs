import { chromium } from "playwright";
const BASE = "http://127.0.0.1:8082";
const browser = await chromium.launch();
const ctx = await browser.newContext({ viewport: { width: 375, height: 667 } });
const page = await ctx.newPage();
await page.goto(BASE + "/login", { waitUntil: "networkidle" });
await page.fill("input[type='password']", "music");
await page.click("button:has-text('登录'), button:has-text('Sign in')");
await page.waitForTimeout(2000);
await page.goto(BASE + "/track/6", { waitUntil: "networkidle" });
await page.waitForTimeout(800);
const info = await page.evaluate(() => {
  const ab = document.querySelector(".appbar");
  const out = { appbar: null, kids: [], parent: null };
  if (ab) {
    const r = ab.getBoundingClientRect();
    out.appbar = { w: Math.round(r.width), left: Math.round(r.left), right: Math.round(r.right), scrollW: ab.scrollWidth, cls: ab.className, style: getComputedStyle(ab).display };
    out.kids = Array.from(ab.children).map((c) => { const cr = c.getBoundingClientRect(); return { tag: c.tagName, cls: String(c.className).slice(0,40), w: Math.round(cr.width), left: Math.round(cr.left), right: Math.round(cr.right), flex: getComputedStyle(c).flex }; });
    const p = ab.parentElement; const pr = p.getBoundingClientRect();
    out.parent = { tag: p.tagName, cls: String(p.className).slice(0,50), w: Math.round(pr.width), scrollW: p.scrollWidth };
  }
  return out;
});
console.log("appbar", JSON.stringify(info.appbar)); for (const k of info.kids) console.log(k.left, k.right, k.w, k.tag, k.cls); console.log("parent", JSON.stringify(info.parent));
await browser.close();
