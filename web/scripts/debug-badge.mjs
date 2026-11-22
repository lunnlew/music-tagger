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
  const out = [];
  for (const b of document.querySelectorAll(".badge.wait")) {
    const r = b.getBoundingClientRect();
    out.push({ right: Math.round(r.right), disp: getComputedStyle(b).display, html: b.outerHTML.slice(0, 100), inAppbar: !!b.closest(".appbar") });
  }
  // appbar 宽度与子项
  const ab = document.querySelector(".appbar");
  const abr = ab.getBoundingClientRect();
  const kids = Array.from(ab.children).map((c) => {
    const cr = c.getBoundingClientRect();
    return { tag: c.tagName, cls: String(c.className).slice(0, 30), w: Math.round(cr.width), right: Math.round(cr.right), d: getComputedStyle(c).display };
  });
  return { vw, appbarRight: Math.round(abr.right), badges: out, kids };
});
console.log(JSON.stringify(info, null, 1));
await browser.close();