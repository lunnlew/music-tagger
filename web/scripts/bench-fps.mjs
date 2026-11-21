/**
 * T02 帧率基准：打开 /library?bench，程序化滚动 3 秒，读 window.__BENCH。
 * 用法：node scripts/bench-fps.mjs（dev server 需在 5173）
 */
import { chromium } from "playwright";

const browser = await chromium.launch({
  args: [
    "--disable-background-timer-throttling",
    "--disable-backgrounding-occluded-windows",
    "--disable-renderer-backgrounding",
  ],
});
const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });

await page.goto("http://localhost:5173/library?bench", {
  waitUntil: "domcontentloaded",
});
await page.waitForFunction(() => window.__BENCH !== undefined, null, {
  timeout: 20000,
});

const bench = await page.evaluate(() => window.__BENCH);
const rows = await page.evaluate(
  () => document.querySelectorAll(".table-scroll .trow").length,
);

await page.screenshot({ path: "tasks/evidence/t02-library.png" });
await browser.close();

console.log(JSON.stringify({ bench, rows }, null, 1));