import { chromium } from "playwright";

const BASE = "http://127.0.0.1:8087";
const browser = await chromium.launch();
const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
const page = await ctx.newPage();
const bad = [];
page.on("response", (r) => {
  if (r.status() >= 400) bad.push({ s: r.status(), u: r.url().replace(BASE, ""), method: r.request().method() });
});
page.on("pageerror", (e) => bad.push({ err: String(e).slice(0, 200) }));
page.on("console", (m) => {
  if (m.type() === "error") bad.push({ console: m.text().slice(0, 200) });
});
await page.addInitScript(() => {
  if (!localStorage.getItem("mt.lang")) localStorage.setItem("mt.lang", "en");
});
await page.goto(BASE + "/login", { waitUntil: "networkidle" });
await page.fill("input[type='password']", "music");
await page.click("button:has-text('Sign in')");
await page.waitForTimeout(2000);
await page.goto(BASE + "/settings-automation", { waitUntil: "networkidle" });
await page.waitForTimeout(1600);
const info = await page.evaluate(() => ({
  url: location.href,
  len: document.body.innerText.length,
  text: document.body.innerText.slice(0, 180),
}));
console.log(JSON.stringify({ info, bad }, null, 1));
await browser.close();