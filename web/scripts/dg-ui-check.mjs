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
const envNote = await page.getByText(/环境变量|environment/i).count();
console.log("env 提示出现:", envNote);
// 填写并测试
// 语言无关：Discogs 卡片里前两个 dlg-input 就是专辑/艺术家
const dgInputs = page.locator(".form-section").filter({ has: page.locator("h2", { hasText: "Discogs" }) }).locator("input.dlg-input");
// 该区块里 dlg-input 顺序：0=token、1=专辑名、2=艺术家
const albumInput = dgInputs.nth(1);
const artistInput = dgInputs.nth(2);
if (await albumInput.count()) {
  await dgInputs.nth(0).fill("");
  await albumInput.fill("Abbey Road");
  await artistInput.fill("The Beatles");
  await page.locator(".form-section").filter({ has: page.locator("h2", { hasText: "Discogs" }) }).getByRole("button", { name: /测试连接|Test connection/ }).click();
  await page.waitForTimeout(6000);
  const notes = await page.locator(".side-note").evaluateAll((els) => els.map((e) => e.textContent?.trim()).filter((x) => x && /查到|Found|测试失败|Test failed|没有匹配|no match/i.test(x)));
  console.log("测试结果:", JSON.stringify(notes));
} else {
  console.log("未找到测试输入框");
}
await page.screenshot({ path: "D:/workspace/music-tagger/target/discogs-ui.png", fullPage: true });
console.log("console errors:", errors.length, errors.slice(0, 3));
await browser.close();
