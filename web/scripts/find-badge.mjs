import { chromium } from "playwright";
const BASE = "http://127.0.0.1:8087";
const browser = await chromium.launch();
for (const [w, h] of [[375, 667], [768, 1024]]) {
  const ctx = await browser.newContext({ viewport: { width: w, height: h } });
  const page = await ctx.newPage();
  await page.addInitScript(() => { if (!localStorage.getItem("mt.lang")) localStorage.setItem("mt.lang", "en"); });
  await page.goto(BASE + "/login", { waitUntil: "networkidle" });
  await page.fill("input[type='password']", "music");
  await page.click("button:has-text('Sign in')");
  await page.waitForTimeout(2000);
  await page.goto(BASE + "/match?track=6", { waitUntil: "networkidle" });
  await page.waitForTimeout(900);
  const info = await page.evaluate(() => {
    const vw = innerWidth;
    const hits = [];
    for (const b of document.querySelectorAll(".badge")) {
      const r = b.getBoundingClientRect();
      if (r.width === 0) continue;
      if (r.right > vw + 1) {
        let chain = "";
        let el = b;
        for (let i = 0; i < 4 && el; i++) {
          chain += (el.tagName || "") + "." + String(el.className || "").slice(0, 30) + " > ";
          el = el.parentElement;
        }
        hits.push({ right: Math.round(r.right), w: Math.round(r.width), display: getComputedStyle(b).display, chain });
      }
    }
    return { vw, hits: hits.slice(0, 5) };
  });
  console.log(w + "x" + h, JSON.stringify(info));
  await ctx.close();
}
await browser.close();