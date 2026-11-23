import { chromium } from "playwright";
const B = "http://127.0.0.1:8091";
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
const errors = [];
page.on("console", (m) => { if (m.type() === "error") errors.push(m.text().slice(0, 120)); });
await page.goto(B + "/login", { waitUntil: "networkidle" });
await page.fill("input[type='password']", "music");
const btns = await page.$$("button");
for (const b of btns) {
  const t = (await b.textContent())?.trim();
  if (t === "登录" || t === "Sign in") { await b.click(); break; }
}
await page.waitForTimeout(2000);
await page.goto(B + "/settings-sources", { waitUntil: "networkidle" });
await page.waitForTimeout(1200);
const hasSection = await page.locator("h2", { hasText: "Discogs" }).count();
console.log("Discogs 区块数:", hasSection);
const placeholders = await page.locator("input.dlg-input").evaluateAll((els) => els.map((e) => e.getAttribute("placeholder")));
console.log("输入框占位:", JSON.stringify(placeholders));
const envNote = await page.getByText("当前 token 来自环境变量").count();
console.log("env 提示出现:", envNote);
// 填写并测试
const albumInput = page.locator("input[placeholder='专辑名']");
const artistInput = page.locator("input[placeholder='艺术家']");
if (await albumInput.count()) {
  await albumInput.fill("Abbey Road");
  await artistInput.fill("The Beatles");
  await page.getByRole("button", { name: "测试连接" }).click();
  await page.waitForTimeout(3500);
  const notes = await page.locator(".side-note").evaluateAll((els) => els.map((e) => e.textContent?.trim()).filter((x) => x && (x.includes("查到") || x.includes("测试失败") || x.includes("没有匹配"))));
  console.log("测试结果:", JSON.stringify(notes));
} else {
  console.log("未找到测试输入框");
}
await page.screenshot({ path: "D:/workspace/music-tagger/target/discogs-ui.png", fullPage: true });
console.log("console errors:", errors.length, errors.slice(0, 3));
await browser.close();
