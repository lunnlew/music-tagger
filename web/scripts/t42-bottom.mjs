import { chromium } from "playwright";
const cases = [[640,"/review"],[640,"/organize"],[640,"/jobs"],[390,"/review"],[390,"/organize"],[390,"/jobs"],[900,"/review"],[900,"/jobs"]];
const browser = await chromium.launch();
const page = await browser.newPage();
const out = [];
for (const [w, r] of cases) {
  await page.setViewportSize({ width: w, height: 800 });
  await page.goto("http://localhost:5173" + r, { timeout: 30000 });
  await page.waitForTimeout(200);
  // 滚到底：window + 所有可滚动容器
  await page.evaluate(() => {
    const all = [document.scrollingElement, ...document.querySelectorAll("*")];
    for (const el of all) { if (el && el.scrollHeight > el.clientHeight + 4) el.scrollTop = el.scrollHeight; }
  });
  await page.waitForTimeout(150);
  const m = await page.evaluate(() => {
    const sb = document.querySelector(".statusbar");
    if (!sb) return { gap: 9999 };
    const sr = sb.getBoundingClientRect();
    let worst = 9999, who = "";
    for (const el of document.querySelectorAll("main .side-note, main .actions, aside .side-note, aside .actions, .table-foot, main > *:last-child")) {
      const er = el.getBoundingClientRect();
      if (er.height === 0) continue;
      const gap = Math.round(sr.top - er.bottom);
      if (gap < worst) { worst = gap; who = el.className || el.tagName; }
    }
    return { gap: worst, who: String(who).slice(0, 40) };
  });
  out.push({ w, r, ...m });
}
await browser.close();
console.log(JSON.stringify(out, null, 1));
