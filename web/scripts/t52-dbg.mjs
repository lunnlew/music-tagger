import { chromium } from "playwright";
const B = "http://127.0.0.1:8092";
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
await page.goto(B + "/login", { waitUntil: "networkidle" });
await page.fill("input[type='password']", "music");
for (const b of await page.$$("button")) {
  const t = (await b.textContent())?.trim();
  if (t === "登录" || t === "Sign in") { await b.click(); break; }
}
await page.waitForTimeout(2000);
// 抓一下实际加载的 bundle 名
const scripts = await page.locator("script[src]").evaluateAll((els) => els.map((e) => e.getAttribute("src")));
console.log("scripts:", JSON.stringify(scripts));
await page.goto(B + "/library", { waitUntil: "networkidle" });
await page.waitForTimeout(1500);
await page.getByRole("button", { name: /补封面|Fill covers/ }).first().click();
await page.waitForTimeout(9000);
const banners = await page.locator(".err-banner").evaluateAll((els) => els.map((e) => (e.textContent || "").trim().slice(0, 120)));
console.log("banners:", JSON.stringify(banners));
const n = await page.locator("[data-testid='fill-embed']").count();
console.log("toggle count:", n);
const me = await page.evaluate(async () => {
  const r = await fetch("/api/me", { credentials: "include" });
  return r.ok ? await r.json() : null;
});
console.log("/api/me:", JSON.stringify(me));
await browser.close();
