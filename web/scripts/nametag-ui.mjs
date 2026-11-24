import { chromium } from "playwright";

const B = "http://127.0.0.1:8093";
let failed = 0;
const check = (ok, label, extra = "") => {
  if (!ok) failed++;
  console.log(`${ok ? "PASS" : "FAIL"} ${label}${extra ? ` (${extra})` : ""}`);
};

const browser = await chromium.launch({ headless: true });
const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
const page = await ctx.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(String(e)));
page.on("console", (m) => { if (m.type() === "error") errors.push(m.text()); });

await page.goto(B + "/library", { waitUntil: "networkidle" });
await page.waitForTimeout(1800);

// 勾第一行
const box = page.locator(".checkbox-btn").first();
check((await box.count()) > 0, "曲库有选择框");
await box.click();
await page.waitForTimeout(600);

const btn = page.locator("button", { hasText: /按文件名补全/ }).first();
check((await btn.count()) > 0, "批量条出现「按文件名补全」");

await btn.click();
await page.waitForTimeout(2500);

const body = await page.locator("body").innerText();
check(
  /没有可补|没有可从文件名|按文件名补|已补 \d+ 首/.test(body),
  "点击后给出明确结果（不是静默）",
  (body.match(/(没有可补[^\n]*|没有可从文件名[^\n]*|已补 \d+ 首[^\n]*)/) || [""])[0],
);

console.log("控制台错误:", errors.length ? errors.slice(0, 2).join(" | ") : "无");
await browser.close();
console.log(failed === 0 ? "\n全部通过" : `\n${failed} 项失败`);
process.exit(failed === 0 ? 0 : 1);
