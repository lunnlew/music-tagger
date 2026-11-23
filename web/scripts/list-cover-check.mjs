import { chromium } from "playwright";
const B = "http://127.0.0.1:8092";
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
const errs = [];
page.on("pageerror", (e) => errs.push(e.message.slice(0, 120)));
await page.goto(B + "/login", { waitUntil: "networkidle" });
await page.fill("input[type='password']", "music");
for (const b of await page.$$("button")) {
  const t = (await b.textContent())?.trim();
  if (t === "登录" || t === "Sign in") { await b.click(); break; }
}
await page.waitForTimeout(2500);
await page.goto(B + "/library", { waitUntil: "networkidle" });
await page.waitForTimeout(2500);
const imgs = await page.locator(".row-cover img").count();
const placeholders = await page.locator(".row-cover-none").count();
const loaded = await page.locator(".row-cover img").evaluateAll((els) => els.map((e) => ({ w: e.naturalWidth, h: e.naturalHeight, src: e.getAttribute("src")?.slice(-24) })));
console.log("缩略图:", imgs, "| 占位:", placeholders);
console.log("已加载:", JSON.stringify(loaded.slice(0, 3)));
await page.screenshot({ path: "D:/workspace/music-tagger/target/list-cover.png", clip: { x: 240, y: 150, width: 690, height: 300 } });
console.log("errors:", errs.length, errs.slice(0, 2));
await browser.close();
