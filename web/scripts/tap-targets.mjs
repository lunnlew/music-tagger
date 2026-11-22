import { chromium } from "playwright";
const BASE = "http://127.0.0.1:8082";
const browser = await chromium.launch();
const ctx = await browser.newContext({ viewport: { width: 375, height: 667 }, hasTouch: true });
const page = await ctx.newPage();
await page.goto(BASE + "/login", { waitUntil: "networkidle" });
await page.fill("input[type='password']", "music");
await page.click("button:has-text('登录'), button:has-text('Sign in')");
await page.waitForTimeout(2000);
const routes = ["/library", "/track/6", "/match?track=6", "/review", "/encoding", "/organize", "/history?track=6", "/jobs", "/import", "/export", "/locks", "/duplicates", "/trash", "/settings", "/settings-automation", "/settings-sources", "/settings-library"];
const all = [];
for (const r of routes) {
  await page.goto(BASE + r, { waitUntil: "networkidle" });
  await page.waitForTimeout(700);
  const small = await page.evaluate(() => {
    const out = [];
    const sel = "button, a, [role=button], input:not([type=hidden]), select, textarea, .chip, .nav-item";
    for (const el of document.querySelectorAll(sel)) {
      const r = el.getBoundingClientRect();
      if (r.width === 0 || r.height === 0) continue;
      const st = getComputedStyle(el);
      if (st.visibility === "hidden" || st.pointerEvents === "none") continue;
      if (r.width < 40 || r.height < 40) {
        out.push({ text: (el.textContent || "").trim().slice(0, 18), tag: el.tagName, cls: String(el.className).slice(0, 40), w: Math.round(r.width), h: Math.round(r.height) });
      }
    }
    return out;
  });
  all.push({ route: r, count: small.length, sample: small.slice(0, 6) });
}
await browser.close();
console.log(JSON.stringify(all, null, 1));
