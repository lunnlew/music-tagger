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
await page.waitForTimeout(2000);
const btn = page.getByRole("button", { name: /补封面|Fill covers/ });
console.log("补封面按钮:", await btn.count());
await btn.first().click();
await page.waitForTimeout(9000);
const banners = await page.locator(".err-banner").evaluateAll((els) => els.map((e) => e.textContent?.trim()));
console.log("横幅:", JSON.stringify(banners));
const execBtn = page.getByRole("button", { name: /^执行$|^Apply$|^Run$/ });
console.log("执行按钮:", await execBtn.count());
if (await execBtn.count()) {
  await execBtn.first().click();
  // 等结果横幅出现（最长 40s）：apply 是全量下载+写盘
  const ok = await page.waitForFunction(
    () => [...document.querySelectorAll(".err-banner")].some((e) => /已补|Filled/i.test(e.textContent || "")),
    { timeout: 40000 },
  ).then(() => true).catch(() => false);
  const after = await page.locator(".err-banner").evaluateAll((els) => els.map((e) => e.textContent?.trim()));
  console.log("出现结果横幅:", ok, "| 内容:", JSON.stringify(after));
}
await page.screenshot({ path: "D:/workspace/music-tagger/target/fill-ui.png", fullPage: false });
console.log("errors:", errs.length, errs.slice(0, 2));
await browser.close();
