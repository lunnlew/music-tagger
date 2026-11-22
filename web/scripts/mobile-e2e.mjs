import { chromium } from "playwright";
import fs from "node:fs";
const BASE = process.env.BASE || "http://127.0.0.1:8083";
const OUT = "D:/workspace/music-tagger/research/responsive";
fs.mkdirSync(OUT, { recursive: true });
const browser = await chromium.launch();
const ctx = await browser.newContext({ viewport: { width: 375, height: 667 }, hasTouch: true });
const page = await ctx.newPage();
const steps = [];
const ok = (name, extra = "") => steps.push({ name, pass: true, extra });
const bad = (name, err) => steps.push({ name, pass: false, extra: String(err).slice(0, 200) });

async function step(name, fn) {
  try { await fn(); ok(name); } catch (e) { bad(name, e.message); }
}

await page.addInitScript(() => { if (!localStorage.getItem("mt.lang")) localStorage.setItem("mt.lang", "en"); });
await step("login", async () => {
  await page.goto(BASE + "/login", { waitUntil: "networkidle" });
  await page.fill("input[type='password']", "music");
  await page.click("button:has-text('Sign in')");
  await page.waitForTimeout(2000);
  if (!page.url().includes("/library")) throw new Error("not redirected: " + page.url());
});
await step("library lists tracks", async () => {
  await page.goto(BASE + "/library", { waitUntil: "networkidle" });
  await page.waitForTimeout(1200);
  const text = await page.textContent("body");
  if (!/\d+\s+tracks/.test(text)) throw new Error("no track count: " + text.slice(0, 120));
});
await step("workbench opens and navigates", async () => {
  await page.click(".wb-trigger");
  await page.waitForTimeout(400);
  const visible = await page.isVisible(".wb-panel");
  if (!visible) throw new Error("panel not visible");
  await page.screenshot({ path: OUT + "/e2e-workbench.png" });
  await page.click(".wb-item:has-text('Match')");
  await page.waitForTimeout(1200);
  if (!page.url().includes("/match")) throw new Error("url " + page.url());
});
await step("match runs for track", async () => {
  await page.waitForTimeout(800);
  const txt = await page.textContent("body");
  if (!/candidates|Candidate/i.test(txt)) throw new Error("no candidate text");
  const btn = await page.$("button:has-text('Match')");
  if (btn) { await btn.click(); await page.waitForTimeout(1800); }
  await page.screenshot({ path: OUT + "/e2e-match.png" });
});
await step("back returns to library", async () => {
  await page.click(".appbar a.btn, .appbar button.btn-ghost");
  await page.waitForTimeout(900);
  if (!page.url().includes("/library")) throw new Error("url " + page.url());
});
await step("row opens detail panel", async () => {
  const cell = page.locator(".p, .name").first();
  await cell.click({ timeout: 5000 });
  await page.waitForTimeout(600);
  await page.screenshot({ path: OUT + "/e2e-detail.png" });
});
await step("settings language switch", async () => {
  await page.goto(BASE + "/settings", { waitUntil: "networkidle" });
  await page.waitForTimeout(900);
  await page.click("button:has-text('简体中文'), button:has-text('Simplified Chinese')");
  await page.waitForTimeout(2500);
  const txt = await page.textContent("body");
  if (!/设置|通用/.test(txt)) throw new Error("not chinese: " + txt.slice(0, 80));
  await page.screenshot({ path: OUT + "/e2e-settings-zh.png" });
});
await browser.close();
fs.writeFileSync(OUT + "/mobile-e2e.json", JSON.stringify(steps, null, 1), "utf8");
console.log(steps.map((s) => `${s.pass ? "PASS" : "FAIL"} ${s.name}${s.extra ? " | " + s.extra : ""}`).join("\n"));
