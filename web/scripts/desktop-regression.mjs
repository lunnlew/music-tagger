import { chromium } from "playwright";
import fs from "node:fs";
const BASE = process.env.BASE || "http://127.0.0.1:8083";
const OUT = "D:/workspace/music-tagger/research/desktop";
fs.mkdirSync(OUT, { recursive: true });
const browser = await chromium.launch();
const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
const page = await ctx.newPage();
const errors = [];
page.on("console", (m) => { if (m.type() === "error") errors.push(m.text().slice(0, 180)); });
page.on("pageerror", (e) => errors.push("pageerror: " + String(e).slice(0, 180)));
// 4xx/5xx 也记下来（带 URL）：console 里只有 "400 (Bad Request)" 时无法定位
const badRequests = [];
page.on("response", (r) => {
  if (r.status() >= 400) badRequests.push(`${r.status()} ${r.request().method()} ${new URL(r.url()).pathname}`);
});
const results = [];
const step = async (name, fn) => {
  const before = errors.length;
  try { await fn(); results.push({ name, pass: true, errors: errors.slice(before) }); }
  catch (e) { results.push({ name, pass: false, error: String(e.message).slice(0, 200), errors: errors.slice(before) }); }
};
await page.addInitScript(() => { if (!localStorage.getItem("mt.lang")) localStorage.setItem("mt.lang", "en"); });
await step("login", async () => {
  await page.goto(BASE + "/login", { waitUntil: "networkidle" });
  await page.fill("input[type='password']", "music");
  await page.click("button:has-text('Sign in')");
  await page.waitForTimeout(2000);
  if (!page.url().includes("/library")) throw new Error("url " + page.url());
});
const routes = ["/library", "/track/6", "/match?track=6", "/review", "/encoding", "/organize", "/history?track=6", "/jobs", "/import", "/export", "/locks", "/duplicates", "/trash", "/onboarding", "/settings", "/settings-automation", "/settings-sources", "/settings-library", "/plugins/x"];
for (const r of routes) {
  await step("route " + r, async () => {
    await page.goto(BASE + r, { waitUntil: "networkidle" });
    await page.waitForTimeout(900);
    const body = await page.textContent("body");
    if (!body || body.trim().length < 20) throw new Error("empty body");
    if (/Cannot read|is not a function|Unexpected token/.test(body)) throw new Error("runtime error text");
    await page.screenshot({ path: OUT + "/1280" + r.replace(/[\/?=]/g, "_") + ".png" });
  });
}
await step("library search filters", async () => {
  await page.goto(BASE + "/library", { waitUntil: "networkidle" });
  await page.waitForTimeout(900);
  const input = page.locator("input[type='search'], input[placeholder*='Search'], input[placeholder*='搜索']").first();
  await input.fill("Beyond");
  await page.waitForTimeout(1200);
  const body = await page.textContent("body");
  if (!/Beyond/i.test(body)) throw new Error("no Beyond result");
});
await step("workbench opens", async () => {
  await page.click(".wb-trigger");
  await page.waitForTimeout(400);
  if (!(await page.isVisible(".wb-panel"))) throw new Error("panel hidden");
  await page.keyboard.press("Escape");
});
await step("settings theme toggle", async () => {
  await page.goto(BASE + "/settings", { waitUntil: "networkidle" });
  await page.waitForTimeout(800);
  const dark = page.locator("button:has-text('Dark')").first();
  if (await dark.count()) { await dark.click(); await page.waitForTimeout(400); }
  const attr = await page.evaluate(() => document.documentElement.getAttribute("data-theme"));
  if (attr !== "dark") throw new Error("theme attr " + attr);
  await page.locator("button:has-text('Light')").first().click();
});
await browser.close();
fs.writeFileSync(OUT + "/regression.json", JSON.stringify(results, null, 1), "utf8");
const failed = results.filter((r) => !r.pass);
console.log("steps", results.length, "failed", failed.length);
for (const f of failed) console.log("FAIL", f.name, f.error);
const errCount = results.reduce((n, r) => n + (r.errors?.length ?? 0), 0);
console.log("console errors", errCount);
  for (const b of [...new Set(badRequests)].slice(0, 8)) console.log("  bad:", b);
for (const e of errors.slice(0, 8)) console.log("  ", e);
