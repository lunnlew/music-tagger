/**
 * 真机/大库 UI 滚动帧率探针（Playwright，无头 Chromium）。
 *
 * 与旧的 bench-fps.mjs 不同：不依赖已删除的 window.__BENCH，改为自己登录、
 * 打开 /library、对 .table-scroll 连续滚动并统计 requestAnimationFrame 帧间隔。
 *
 * 用法（先起前端：web 下 npm run dev，或 mt-server --dist web/dist）：
 *   MT_PASSWORD=music node tools/bench-fps-live.mjs \
 *     --base http://localhost:5173 --out <local.json> [--ms 3000]
 *
 * 只读：只发登录与 GET 请求，不修改任何数据。
 */
import { chromium } from "playwright";
import fs from "node:fs";

function parseArgs(argv) {
  const out = {};
  for (const a of argv) {
    const m = /^--([^=]+)=(.*)$/.exec(a);
    if (m) out[m[1]] = m[2];
  }
  return out;
}

const args = parseArgs(process.argv.slice(2));
const base = (args.base || "http://localhost:5173").replace(/\/+$/, "");
const outFile = args.out || "";
const durationMs = Number(args.ms || 3000);
const password = process.env.MT_PASSWORD || "music";

const browser = await chromium.launch({
  args: [
    "--disable-background-timer-throttling",
    "--disable-backgrounding-occluded-windows",
    "--disable-renderer-backgrounding",
  ],
});
const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
const page = await ctx.newPage();
const consoleErrors = [];
page.on("console", (m) => {
  if (m.type() === "error") consoleErrors.push(m.text());
});
const loginResp = await ctx.request.post(`${base}/api/login`, {
  data: { password },
  headers: { Origin: base },
});
const loginStatus = loginResp.status();
await page.goto(`${base}/library?all`, { waitUntil: "domcontentloaded" });
await page.waitForSelector('[data-testid="track-row"]', { timeout: 30000 });
await page.waitForTimeout(1500);

const result = await page.evaluate(async (ms) => {
  const el = document.querySelector(".table-scroll");
  if (!el) return { error: "no .table-scroll" };
  el.scrollTop = 0;
  await new Promise((r) => setTimeout(r, 300));
  const frames = [];
  let start = performance.now();
  let last = start;
  await new Promise((resolve) => {
    function tick(now) {
      frames.push(now - last);
      last = now;
      el.scrollTop += 6;
      if (now - start < ms) requestAnimationFrame(tick);
      else resolve();
    }
    requestAnimationFrame(tick);
  });
  const sorted = [...frames].sort((a, b) => a - b);
  const avg = frames.reduce((s, v) => s + v, 0) / frames.length;
  return {
    domRows: document.querySelectorAll('[data-testid="track-row"]').length,
    frames: frames.length,
    avgFrameMs: Math.round(avg * 100) / 100,
    fps: Math.round((1000 / avg) * 10) / 10,
    p95FrameMs: Math.round(sorted[Math.floor(sorted.length * 0.95)] * 100) / 100,
    slowFramesOver33ms: frames.filter((v) => v > 33.4).length,
    scrollHeight: el.scrollHeight,
    finalScrollTop: Math.round(el.scrollTop),
  };
}, durationMs);
const countText = await page.evaluate(
  () => document.body.innerText.match(/\d[\d,]*\s*首/)?.[0] ?? null,
);
await browser.close();
const report = { loginStatus, countText, consoleErrors, ...result };
if (outFile) fs.writeFileSync(outFile, JSON.stringify(report, null, 2));
console.log(JSON.stringify(report, null, 2));
