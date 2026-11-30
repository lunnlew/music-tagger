import { chromium } from "playwright";
import { PNG } from "pngjs";
import fs from "node:fs";

const APP = "http://127.0.0.1:8087";
const DESIGN_DIR = "D:/workspace/music-tagger/design";
const OUT = "D:/workspace/music-tagger/research/compare";
fs.mkdirSync(OUT, { recursive: true });

const MAP = [
  ["login.html", "/login", false],
  ["settings-general.html", "/settings", true],
  ["settings-automation.html", "/settings-automation", true],
  ["settings-sources.html", "/settings-sources", true],
  ["settings-library.html", "/settings-library", true],
  ["locks.html", "/locks", true],
  ["trash.html", "/trash", true],
  ["jobs.html", "/jobs", true],
  ["export.html", "/export", true],
  ["import.html", "/import", true],
  ["onboarding.html", "/onboarding", true],
  ["library.html", "/library", true],
  ["match.html", "/match?track=6", true],
  ["review.html", "/review", true],
  ["encoding.html", "/encoding", true],
  ["organize.html", "/organize", true],
  ["history.html", "/history?track=6", true],
  ["duplicates.html", "/duplicates", true],
  ["track.html", "/track/6", true],
  ["plugin-detail.html", "/plugins/x", true],
];

const W = 1280;
const H = 800;
const browser = await chromium.launch();

async function shot(page, url) {
  await page.goto(url, { waitUntil: "networkidle", timeout: 25000 }).catch(() => {});
  await page.waitForTimeout(900);
  return await page.screenshot({ type: "png" });
}

function diff(bufA, bufB) {
  const a = PNG.sync.read(bufA);
  const b = PNG.sync.read(bufB);
  const w = Math.min(a.width, b.width);
  const h = Math.min(a.height, b.height);
  let diffP = 0;
  let total = 0;
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      const i = (y * w + x) * 4;
      const dr = Math.abs(a.data[i] - b.data[i]);
      const dg = Math.abs(a.data[i + 1] - b.data[i + 1]);
      const db = Math.abs(a.data[i + 2] - b.data[i + 2]);
      total++;
      if (dr + dg + db > 60) diffP++;
    }
  }
  return { pct: total ? ((diffP / total) * 100).toFixed(1) : "100", total, diffP };
}

const ctxApp = await browser.newContext({ viewport: { width: W, height: H } });
const pageApp = await ctxApp.newPage();
await pageApp.goto(APP + "/login", { waitUntil: "networkidle" });
await pageApp.fill("input[type='password']", "music");
await pageApp.click("button:has-text('登录'), button:has-text('Sign in')");
await pageApp.waitForTimeout(2000);

const results = [];
for (const [file, route, needsAuth] of MAP) {
  const ctxD = await browser.newContext({ viewport: { width: W, height: H } });
  const pageD = await ctxD.newPage();
  const shotD = await shot(pageD, "file:///" + DESIGN_DIR.replace(/\\/g, "/") + "/" + file);
  await ctxD.close();
  const shotA = needsAuth ? await shot(pageApp, APP + route) : await shot(pageApp, APP + "/login");
  if (needsAuth) await pageApp.goto(APP + route, { waitUntil: "domcontentloaded" });
  const r = diff(shotD, shotA);
  fs.writeFileSync(`${OUT}/${file.replace(".html", "")}-design.png`, shotD);
  fs.writeFileSync(`${OUT}/${file.replace(".html", "")}-app.png`, shotA);
  results.push({ screen: file.replace(".html", ""), pct: r.pct, diffP: r.diffP, total: r.total });
  console.log(r.pct.padStart(5) + "%  " + file.replace(".html", ""));
}
await browser.close();
fs.writeFileSync(OUT + "/compare.json", JSON.stringify(results, null, 1), "utf8");
console.log("---");
const ok = results.filter((r) => parseFloat(r.pct) < 3);
console.log("screens < 3%:", ok.length, "/", results.length);