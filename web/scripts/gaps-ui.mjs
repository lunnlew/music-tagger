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

await page.goto(B + "/gaps", { waitUntil: "networkidle" });
await page.waitForTimeout(1600);

const body = await page.locator("body").innerText();
check(/Library gaps|曲库缺口/.test(body), "缺口页打开");
check(/Missing cover|缺封面/.test(body), "有「缺封面」类");
check(/File gone|文件已失/.test(body), "有「文件已失」类");
check(/Not in library|未入库文件/.test(body), "有「未入库文件」类");
check(/This library has \d+|这个库共 \d+/.test(body), "显示库内总数",
  (body.match(/(This library has \d+|这个库共 \d+)/) || [""])[0]);

// 点「缺封面」看清单
const coverCard = page.locator("button[aria-pressed]").filter({ hasText: /Missing cover|缺封面/ }).first();
await coverCard.click();
await page.waitForTimeout(1200);
check((await coverCard.getAttribute("aria-pressed")) === "true", "卡片可展开");
const afterClick = await page.locator("body").innerText();
check(
  /Missing cover\s*·\s*\d+|缺封面\s*·\s*\d+/.test(afterClick),
  "清单标题带条数",
  (afterClick.match(/(Missing cover\s*·\s*\d+|缺封面\s*·\s*\d+)/) || [""])[0],
);
check(/\.(flac|mp3|m4a)/i.test(afterClick), "清单里真的有文件路径");

// 「缺流派」也点一下，验证切换
const genreCard = page.locator("button[aria-pressed]").filter({ hasText: /Missing genre|缺流派/ }).first();
await genreCard.click();
await page.waitForTimeout(1000);
check((await genreCard.getAttribute("aria-pressed")) === "true", "可切换到其它类");

console.log("控制台错误:", errors.length ? errors.slice(0, 2).join(" | ") : "无");
await browser.close();
console.log(failed === 0 ? "\n全部通过" : `\n${failed} 项失败`);
process.exit(failed === 0 ? 0 : 1);
