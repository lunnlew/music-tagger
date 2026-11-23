import { chromium } from "playwright";
const B = "http://127.0.0.1:8091";
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
page.on("pageerror", (e) => console.log("PAGEERROR:", e.message.slice(0, 200)));
await page.goto(B + "/login", { waitUntil: "networkidle" });
await page.fill("input[type='password']", "music");
for (const b of await page.$$("button")) {
  const t = (await b.textContent())?.trim();
  if (t === "登录" || t === "Sign in") { await b.click(); break; }
}
await page.waitForTimeout(2500);
console.log("after login url:", page.url());
await page.goto(B + "/settings-sources", { waitUntil: "networkidle" });
await page.waitForTimeout(2000);
console.log("url:", page.url());
const h2s = await page.locator("h2").evaluateAll((els) => els.map((e) => e.textContent?.trim()));
console.log("h2 list:", JSON.stringify(h2s));
const body = (await page.locator("body").innerText()).slice(0, 400);
console.log("body head:", body.replace(/\n+/g, " | ").slice(0, 350));
await browser.close();
