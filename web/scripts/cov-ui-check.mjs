import { chromium } from "playwright";
const B = "http://127.0.0.1:8092";
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1280, height: 950 } });
const errs = [];
page.on("pageerror", (e) => errs.push(e.message.slice(0, 150)));
page.on("console", (m) => { if (m.type() === "error") errs.push("console: " + m.text().slice(0, 100)); });
await page.goto(B + "/login", { waitUntil: "networkidle" });
await page.fill("input[type='password']", "music");
for (const b of await page.$$("button")) {
  const t = (await b.textContent())?.trim();
  if (t === "登录" || t === "Sign in") { await b.click(); break; }
}
await page.waitForTimeout(2000);
await page.goto(B + "/track/5", { waitUntil: "networkidle" });
await page.waitForTimeout(1500);
const btn = page.getByRole("button", { name: /查找封面|Find cover/ });
console.log("查找封面按钮:", await btn.count());
await btn.first().click();
// 记录 candidates 响应
const respP = page.waitForResponse((r) => r.url().includes("/cover/candidates"), { timeout: 40000 }).catch(() => null);
await respP.then(async (r) => { if (r) { const b = await r.text().catch(() => ""); console.log("candidates HTTP", r.status(), "| body:", b.slice(0, 200)); } });
await page.waitForTimeout(20000);
const thumbs = await page.locator("div[style*='grid-template-columns'] button img").count();
console.log("候选缩略图:", thumbs);
const note = await page.locator(".side-note").evaluateAll((els) => els.map((e) => e.textContent?.trim()).filter(Boolean));
console.log("提示:", JSON.stringify(note.slice(-3)));
if (thumbs > 0) {
  const applied = page.waitForResponse((r) => r.url().includes("/cover/from-url"), { timeout: 60000 }).catch(() => null);
  await page.locator("div[style*='grid-template-columns'] button").first().click();
  await applied.then(async (r) => { if (r) { const b = await r.text().catch(() => ""); console.log("from-url HTTP", r.status(), "| body:", b.slice(0, 180)); } });
  await page.waitForTimeout(15000);
  const note2 = await page.locator(".side-note").evaluateAll((els) => els.map((e) => e.textContent?.trim()).filter(Boolean));
  console.log("应用后提示:", JSON.stringify(note2.slice(-2)));
}
await page.screenshot({ path: "D:/workspace/music-tagger/target/cover-ui.png", fullPage: false });
console.log("errors:", errs.length, errs.slice(0, 3));
await browser.close();
