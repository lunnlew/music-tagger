import { chromium } from "playwright";
const B = "http://127.0.0.1:8092";
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1280, height: 860 } });
const errs = [];
page.on("pageerror", (e) => errs.push(e.message.slice(0, 120)));
page.on("console", (m) => { if (m.type() === "error") errs.push(m.text().slice(0, 120)); });
await page.goto(B + "/login", { waitUntil: "networkidle" });
await page.fill("input[type='password']", "music");
for (const b of await page.$$("button")) {
  const t = (await b.textContent())?.trim();
  if (t === "登录" || t === "Sign in") { await b.click(); break; }
}
await page.waitForTimeout(1500);
await page.goto(B + "/jobs", { waitUntil: "networkidle" });
await page.waitForTimeout(1500);
const items = await page.locator(".task-item .tt").allTextContents();
const metas = await page.locator(".task-item .tm").allTextContents();
console.log("任务条数:", items.length);
for (let i = 0; i < Math.min(items.length, 8); i++) console.log("  -", items[i], "|", metas[i]);
const head = await page.locator(".progress-head h1").first().textContent().catch(() => null);
console.log("详情标题:", head);
await page.screenshot({ path: "D:/workspace/music-tagger/target/jobs-page.png", fullPage: false });
console.log("页面错误:", errs.length, errs.slice(0, 2).join(" | "));
await browser.close();
