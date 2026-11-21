import { chromium } from "playwright";

const routes = ["/library","/track/0","/match","/review","/encoding","/organize","/history","/jobs","/import","/import/map","/export","/locks","/duplicates","/trash","/plugins/x","/settings","/settings-automation","/settings-sources","/settings-library"];
const widths = [1200, 1080, 900, 640, 390];
const browser = await chromium.launch();
const page = await browser.newPage();
const out = [];
for (const w of widths) {
  await page.setViewportSize({ width: w, height: 800 });
  for (const r of routes) {
    await page.goto("http://localhost:5173" + r, { timeout: 30000 });
    await page.waitForTimeout(120);
    const m = await page.evaluate(() => {
      const de = document.documentElement;
      const sb = document.querySelector(".statusbar");
      let overlap = 0;
      if (sb) {
        const sr = sb.getBoundingClientRect();
        if (getComputedStyle(sb).position === "fixed") {
          for (const el of document.querySelectorAll("body *")) {
            const er = el.getBoundingClientRect();
            if (er.height > 0 && er.bottom > sr.top + 1 && er.top < sr.top) {
              overlap = Math.max(overlap, Math.round(er.bottom - sr.top));
            }
          }
        }
      }
      return { overflow: Math.round(de.scrollWidth - de.clientWidth), overlap };
    });
    out.push({ w, r, ...m });
  }
}
await browser.close();
const bad = out.filter((x) => x.overflow > 0 || x.overlap > 5);
console.log("total", out.length, "bad", bad.length);
console.log(JSON.stringify(bad, null, 1));
