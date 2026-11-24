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

// 勾一行
await page.locator(".checkbox-btn").first().click();
await page.waitForTimeout(600);

const btn = page.locator("button", { hasText: /批量动作/ }).first();
check((await btn.count()) > 0, "批量条出现「批量动作」");
await btn.click();
await page.waitForTimeout(1200);

// 第一步表单：操作 + 字段
const dialogText = await page.locator("body").innerText();
check(/替换文字/.test(dialogText), "弹出操作选择（含「替换文字」）");
check(/目标字段/.test(dialogText) || /所有文本字段/.test(dialogText), "有目标字段选择");

// 选「改大小写」→ 下一步
const dlg = page.locator(".dlg");
await dlg.locator("select").first().selectOption("case");
await dlg.locator("button", { hasText: /下一步/ }).first().click();
await page.waitForTimeout(900);

const step2 = await page.locator("body").innerText();
check(/改大小写/.test(step2) && /模式/.test(step2), "第二步要模式参数");

// 选 lower → 预览
const dlg2 = page.locator(".dlg");
await dlg2.locator("select").last().selectOption("lower");
await dlg2.locator("button", { hasText: /预览/ }).first().click();
await page.waitForTimeout(1500);

const afterPreview = await page.locator("body").innerText();
const hasConfirm = /执行/.test(afterPreview);
const noChange = /没有会产生变化/.test(afterPreview);
check(hasConfirm || noChange, "预览后给出确认框或「没有变化」", noChange ? "没有变化" : "有确认框");

if (hasConfirm) {
  await page.locator(".dlg").locator("button", { hasText: /执行/ }).last().click();
  await page.waitForTimeout(2500);
  const result = await page.locator("body").innerText();
  check(/已改 \d+ 首/.test(result), "执行后给出结果",
    (result.match(/已改 \d+ 首[^\n]*/) || [""])[0]);
}

console.log("控制台错误:", errors.length ? errors.slice(0, 2).join(" | ") : "无");
await browser.close();
console.log(failed === 0 ? "\n全部通过" : `\n${failed} 项失败`);
process.exit(failed === 0 ? 0 : 1);
