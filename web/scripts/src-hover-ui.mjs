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

await page.goto(B + "/track/5", { waitUntil: "networkidle" });
await page.waitForTimeout(1200);

// 1) 行内不再有任何来源文字
const bodyText = await page.locator(".track-fields").innerText();
check(!/源[:：]/.test(bodyText), "字段区没有行内「源：」文字");
check(!/手动\s*100%/.test(bodyText), "没有「手动 100%」");

// 2) 机器来源的标签有点状下划线提示
const machineLabels = page.locator(".edit-row .k.has-src");
const mn = await machineLabels.count();
check(mn >= 1, "机器来源的字段标签可识别", `${mn} 个`);

// 3) 悬停能看到来源
if (mn > 0) {
  const t = await machineLabels.first().getAttribute("title");
  check(!!t && t.includes("Auto"), "标签 title 带来源", t || "无");
  const deco = await machineLabels.first().evaluate((el) => getComputedStyle(el).textDecorationLine);
  check(deco.includes("underline"), "点状下划线生效", deco);
}

// 4) 手动字段没有下划线（不制造噪音）
const allK = page.locator(".edit-row .k");
const total = await allK.count();
check(total > mn, "手动字段没有下划线标记", `${mn}/${total} 有标记`);

console.log("控制台错误:", errors.length ? errors.slice(0, 2).join(" | ") : "无");
await browser.close();
console.log(failed === 0 ? "\n全部通过" : `\n${failed} 项失败`);
process.exit(failed === 0 ? 0 : 1);
