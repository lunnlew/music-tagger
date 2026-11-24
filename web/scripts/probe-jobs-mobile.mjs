import { chromium } from "playwright";

const browser = await chromium.launch({ headless: true });
const ctx = await browser.newContext({ viewport: { width: 390, height: 844 } });
const page = await ctx.newPage();
await page.goto("http://127.0.0.1:8093/jobs", { waitUntil: "networkidle" });
await page.waitForTimeout(1500);

const info = await page.evaluate(() => {
  const out = [];
  const push = (label, el) => {
    if (!el) return out.push({ label, missing: true });
    const r = el.getBoundingClientRect();
    const cs = getComputedStyle(el);
    out.push({
      label,
      tag: el.tagName + (el.className ? "." + String(el.className).split(" ").join(".") : ""),
      x: Math.round(r.x),
      y: Math.round(r.y),
      w: Math.round(r.width),
      h: Math.round(r.height),
      display: cs.display,
      position: cs.position,
      overflow: cs.overflow,
      height: cs.height,
      cols: cs.gridTemplateColumns,
    });
  };
  push("shell", document.querySelector(".shell-jobs"));
  push("aside1", document.querySelector(".shell-jobs > aside:nth-of-type(1)"));
  push("main", document.querySelector(".shell-jobs > main"));
  push("aside2", document.querySelector(".shell-jobs > aside:nth-of-type(2)"));
  push("queue", document.querySelector(".queue"));
  push("detail-head", document.querySelector(".detail-head"));
  push("statusbar", document.querySelector(".statusbar"));
  return out;
});

for (const i of info) {
  if (i.missing) {
    console.log(i.label.padEnd(12), "不存在");
    continue;
  }
  console.log(
    i.label.padEnd(12),
    `${i.x},${i.y} ${i.w}×${i.h}`.padEnd(20),
    `display=${i.display}`.padEnd(16),
    `pos=${i.position}`.padEnd(12),
    `overflow=${i.overflow}`.padEnd(10),
    `cols=${i.cols}`,
  );
}

await browser.close();
