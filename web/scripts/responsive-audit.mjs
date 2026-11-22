import { chromium } from "playwright";
import fs from "node:fs";

const BASE = process.env.BASE || "http://127.0.0.1:8082";
const OUT = "D:/workspace/music-tagger/research/responsive";
fs.mkdirSync(OUT, { recursive: true });

const browser = await chromium.launch();
const results = [];

async function login(page) {
  await page.goto(BASE + "/login", { waitUntil: "networkidle" });
  await page.fill("input[type='password']", "music");
  await page.click("button:has-text('登录'), button:has-text('Sign in')");
  await page.waitForTimeout(2000);
}

for (const [w, h] of [[375, 667], [430, 932], [768, 1024], [1280, 800]]) {
  const ctx = await browser.newContext({ viewport: { width: w, height: h } });
  const page = await ctx.newPage();
  await login(page);
  for (const route of ["/library", "/track/6", "/settings", "/jobs", "/match?track=6", "/settings-library", "/export", "/import", "/review", "/trash", "/locks"]) {
    await page.goto(BASE + route, { waitUntil: "networkidle" });
    await page.waitForTimeout(900);
    const info = await page.evaluate(() => {
      const vw = window.innerWidth;
      const docW = document.documentElement.scrollWidth;
      const over = [];
      for (const el of document.querySelectorAll("body *")) {
        const r = el.getBoundingClientRect();
        if (r.width === 0 || r.height === 0) continue;
        const st = getComputedStyle(el);
        if (st.position === "fixed" || st.visibility === "hidden" || st.display === "none") continue;
        // 被 overflow 裁剪的溢出不算问题（页面无横向滚动即可）
        let clipped = false;
        for (let a = el.parentElement; a && !clipped; a = a.parentElement) {
          const ast = getComputedStyle(a);
          if ((ast.overflowX === "hidden" || ast.overflowX === "auto") && a.getBoundingClientRect().right <= vw + 1) clipped = true;
        }
        if (clipped) continue;
        if (r.right > vw + 2 || r.left < -2) {
          over.push({ tag: el.tagName, cls: (el.className || "").toString().slice(0, 60), left: Math.round(r.left), right: Math.round(r.right) });
        }
      }
      const sb = document.querySelector(".statusbar");
      const sbRect = sb ? sb.getBoundingClientRect() : null;
      const appbar = document.querySelector(".appbar");
      const abRect = appbar ? appbar.getBoundingClientRect() : null;
      const main = document.querySelector("main, .main, .app-main");
      const mainRect = main ? main.getBoundingClientRect() : null;
      return {
        vw, docW,
        hScroll: docW > vw + 2,
        overlapping: over.slice(0, 8),
        statusbar: sbRect ? { top: Math.round(sbRect.top), height: Math.round(sbRect.height), bottom: Math.round(sbRect.bottom) } : null,
        appbar: abRect ? { top: Math.round(abRect.top), height: Math.round(abRect.height) } : null,
        mainBottom: mainRect ? Math.round(mainRect.bottom) : null,
        scrollH: document.documentElement.scrollHeight,
      };
    });
    const shot = `${OUT}/${w}x${h}${route.replace(/[\/?=]/g, "_")}.png`;
    await page.screenshot({ path: shot, fullPage: false });
    results.push({ viewport: `${w}x${h}`, route, ...info, shot });
  }
  await ctx.close();
}
await browser.close();
fs.writeFileSync(OUT + "/audit.json", JSON.stringify(results, null, 1), "utf8");
const problems = results.filter((r) => r.hScroll || r.overlapping.length > 0 || (r.statusbar && r.statusbar.height > 0 && r.mainBottom && r.mainBottom > r.statusbar.top + 1));
console.log("cases", results.length, "problems", problems.length);
for (const p of problems.slice(0, 20)) console.log(p.viewport, p.route, "hScroll", p.hScroll, "docW", p.docW, "over", p.overlapping.length, p.overlapping[0]?.cls);
