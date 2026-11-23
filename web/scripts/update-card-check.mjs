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
await page.waitForTimeout(2000);
await page.goto(B + "/settings", { waitUntil: "networkidle" });
await page.waitForTimeout(1500);
const hasCard = await page.getByText(/关于更新|About updates/i).count();
const webNote = await page.getByText(/网页版没有自动更新|only available in the desktop/i).count();
console.log("关于更新卡片:", hasCard, "| 网页版提示:", webNote, "| errors:", errs.length);
await page.screenshot({ path: "D:/workspace/music-tagger/target/update-card.png", clip: { x: 940, y: 60, width: 340, height: 260 } });
await browser.close();
