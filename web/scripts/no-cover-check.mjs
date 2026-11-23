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
const nav = page.getByRole("link", { name: /缺封面|Missing cover/ });
console.log("侧栏缺封面条目:", await nav.count());
const countText = await nav.first().textContent().catch(() => null);
console.log("条目文本:", JSON.stringify(countText?.trim()));
const beforeRows = await page.locator(".trow").count();
await nav.first().click();
await page.waitForTimeout(2500);
const afterRows = await page.locator(".trow").count();
console.log("筛选前:", beforeRows, "行 -> 筛选后:", afterRows, "行");
const thumbs = await page.locator(".row-cover img").count();
const placeholders = await page.locator(".row-cover-none").count();
console.log("筛选后 缩略图:", thumbs, "占位:", placeholders);
await page.screenshot({ path: "D:/workspace/music-tagger/target/no-cover-view.png", clip: { x: 0, y: 60, width: 940, height: 420 } });
console.log("errors:", errs.length, errs.slice(0, 2));
await browser.close();
