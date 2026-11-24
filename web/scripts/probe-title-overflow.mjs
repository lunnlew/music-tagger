import { chromium } from "playwright";

const browser = await chromium.launch({ headless: true });
const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
const page = await ctx.newPage();
await page.goto("http://127.0.0.1:8093/library", { waitUntil: "networkidle" });
await page.waitForTimeout(1500);

const r1 = await page.evaluate(() => {
  const cell = document.querySelector(".trow .title");
  if (!cell) return null;
  const cs = getComputedStyle(cell);
  return {
    outer: cell.outerHTML.slice(0, 300),
    display: cs.display,
    width: Math.round(cell.getBoundingClientRect().width),
    children: [...cell.children].map((c) => {
      const s = getComputedStyle(c);
      return {
        tag: c.tagName,
        cls: c.className,
        text: (c.textContent || "").slice(0, 30),
        w: Math.round(c.getBoundingClientRect().width),
        display: s.display,
        overflow: s.overflow,
        flex: s.flex,
        minWidth: s.minWidth,
      };
    }),
  };
});
console.log("曲库行 title 单元格:", JSON.stringify(r1, null, 2));

const r2 = await page.evaluate(() => {
  const row = document.querySelector(".tag-ext-row");
  if (!row) return null;
  const cs = getComputedStyle(row);
  return {
    display: cs.display,
    width: Math.round(row.getBoundingClientRect().width),
    children: [...row.children].map((c) => {
      const s = getComputedStyle(c);
      return {
        cls: c.className,
        text: (c.textContent || "").slice(0, 26),
        w: Math.round(c.getBoundingClientRect().width),
        flex: s.flex,
        maxWidth: s.maxWidth,
        overflow: s.overflow,
      };
    }),
  };
});
console.log("扩展字段行:", JSON.stringify(r2, null, 2));

await browser.close();
