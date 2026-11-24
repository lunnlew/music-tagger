import { chromium } from "playwright";

const browser = await chromium.launch({ headless: true });
const ctx = await browser.newContext({ viewport: { width: 390, height: 844 } });
const page = await ctx.newPage();
await page.goto("http://127.0.0.1:8093/track/5", { waitUntil: "networkidle" });
await page.waitForTimeout(1500);

const r = await page.evaluate(() => {
  const head = document.querySelector(".review-head");
  const box = head?.firstElementChild;
  const cs = head ? getComputedStyle(head) : null;
  const bcs = box ? getComputedStyle(box) : null;
  const rect = (el) => {
    const x = el.getBoundingClientRect();
    return { x: Math.round(x.x), y: Math.round(x.y), w: Math.round(x.width), h: Math.round(x.height) };
  };
  return {
    head: head ? { display: cs.display, gap: cs.gap, flexWrap: cs.flexWrap, ...rect(head) } : null,
    box: box
      ? { tag: box.tagName, display: bcs.display, flexDir: bcs.flexDirection, gap: bcs.gap, ...rect(box) }
      : null,
    children: box
      ? [...box.children].map((c) => ({
          tag: c.tagName,
          cls: c.className,
          text: (c.textContent || "").slice(0, 20),
          ...rect(c),
          display: getComputedStyle(c).display,
          whiteSpace: getComputedStyle(c).whiteSpace,
        }))
      : [],
  };
});
console.log(JSON.stringify(r, null, 2));
await browser.close();
