/**
 * T02 甯х巼鍩哄噯锛氭墦寮€ /library?bench锛岀▼搴忓寲婊氬姩 3 绉掞紝璇?window.__BENCH銆? * 鐢ㄦ硶锛歯ode scripts/bench-fps.mjs锛坉ev server 闇€鍦?5173锛? */
import { chromium } from "playwright";

const browser = await chromium.launch({
  args: [
    "--disable-background-timer-throttling",
    "--disable-backgrounding-occluded-windows",
    "--disable-renderer-backgrounding",
  ],
});
const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });

await page.goto("http://localhost:5173/library?all&bench", {
  waitUntil: "domcontentloaded",
});
await page.waitForFunction(() => window.__BENCH !== undefined, null, {
  timeout: 20000,
});

const bench = await page.evaluate(() => window.__BENCH);
const rows = await page.evaluate(
  () => document.querySelectorAll(".table-scroll .trow").length,
);

await page.screenshot({ path: "../tasks/evidence/t02-library.png" });
await browser.close();

console.log(JSON.stringify({ bench, rows }, null, 1));
