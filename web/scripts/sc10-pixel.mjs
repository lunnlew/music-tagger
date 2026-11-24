// SC10：逐屏像素比对（设计稿 design/*.html vs 实现 /路由），1440×900
// 用 pngjs 解码后逐像素比，阈值 24（每通道）以忽略抗锯齿差异。
import { chromium } from "playwright";
import { PNG } from "pngjs";
import { existsSync } from "node:fs";

const B = process.env.MT_BASE || "http://127.0.0.1:8093";
const SIZE = { width: 1440, height: 900 };
const THRESHOLD = 24;

const PAIRS = [
  ["login.html", "/login"],
  ["onboarding.html", "/onboarding"],
  ["library.html", "/library"],
  ["track.html", "/track/5"],
  ["match.html", "/match"],
  ["encoding.html", "/encoding"],
  ["organize.html", "/organize"],
  ["history.html", "/history"],
  ["jobs.html", "/jobs"],
  ["import.html", "/import"],
  ["import-map.html", "/import/map"],
  ["export.html", "/export"],
  ["trash.html", "/trash"],
  ["plugin-detail.html", "/plugins/x"],
  ["settings-general.html", "/settings"],
  ["settings-automation.html", "/settings-automation"],
  ["settings-sources.html", "/settings-sources"],
  ["settings-library.html", "/settings-library"],
  ["review.html", "/review"],
  ["duplicates.html", "/duplicates"],
  ["locks.html", "/locks"],
];

function diffPct(a, b) {
  if (a.width !== b.width || a.height !== b.height) {
    return { pct: 100, note: `尺寸不同 ${a.width}x${a.height} vs ${b.width}x${b.height}` };
  }
  let bad = 0;
  const total = a.width * a.height;
  for (let i = 0; i < total; i++) {
    const o = i * 4;
    const d =
      Math.abs(a.data[o] - b.data[o]) +
      Math.abs(a.data[o + 1] - b.data[o + 1]) +
      Math.abs(a.data[o + 2] - b.data[o + 2]);
    if (d > THRESHOLD * 3) bad++;
  }
  return { pct: Math.round((bad / total) * 1000) / 10 };
}

// 设计稿只在开发机本地（.gitignore 里有 /design/），不在就跳过
if (!existsSync("../design")) {
  console.log("design/ 不在本地，跳过像素比对；见 docs/design/RETIRED.md");
  process.exit(0);
}

const browser = await chromium.launch({ headless: true });
const ctx = await browser.newContext({ viewport: SIZE, deviceScaleFactor: 1 });

const rows = [];
for (const [design, route] of PAIRS) {
  const p1 = await ctx.newPage();
  let designPng = null;
  try {
    await p1.goto("file:///D:/workspace/music-tagger/design/" + design, { waitUntil: "load" });
    await p1.waitForTimeout(500);
    designPng = PNG.sync.read(await p1.screenshot());
  } catch (e) {
    rows.push({ design, route, pct: null, note: "设计稿打不开: " + String(e).slice(0, 60) });
    await p1.close();
    continue;
  }
  await p1.close();

  const p2 = await ctx.newPage();
  try {
    await p2.goto(B + route, { waitUntil: "networkidle", timeout: 20000 });
    await p2.waitForTimeout(1200);
    const appPng = PNG.sync.read(await p2.screenshot());
    const r = diffPct(designPng, appPng);
    rows.push({ design, route, ...r });
  } catch (e) {
    rows.push({ design, route, pct: null, note: "应用页打不开: " + String(e).slice(0, 60) });
  }
  await p2.close();
}

console.log("SC10 逐屏像素比对（1440×900，阈值 24/通道）");
console.log("设计稿".padEnd(26) + "路由".padEnd(24) + "差异");
for (const r of rows) {
  console.log(
    r.design.padEnd(26) +
      r.route.padEnd(24) +
      (r.pct === null ? "打不开 " + (r.note || "") : r.pct + "%" + (r.pct !== null && r.pct < 3 ? "  ✔<3%" : "")),
  );
}
const withPct = rows.filter((r) => r.pct !== null);
const pass = withPct.filter((r) => r.pct < 3);
const avg = withPct.length ? Math.round((withPct.reduce((a, r) => a + r.pct, 0) / withPct.length) * 10) / 10 : 0;
console.log("");
console.log(`<3% 的屏：${pass.length}/${withPct.length}；平均差异 ${avg}%`);

await browser.close();
