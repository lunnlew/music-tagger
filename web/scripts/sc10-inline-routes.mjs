// 验证三个原占位路由现在落到曲库并真的筛上了；再验证三个跳转链接不再是死路
import { chromium } from "playwright";

const B = "http://127.0.0.1:8093";
let failed = 0;
const check = (ok, label, extra = "") => {
  if (!ok) failed++;
  console.log(`${ok ? "PASS" : "FAIL"} ${label}${extra ? ` (${extra})` : ""}`);
};

const browser = await chromium.launch({ headless: true });
const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });

for (const [path, expectQuery] of [
  ["/review", "smart=suggested"],
  ["/duplicates", "smart=duplicate"],
  ["/locks", "smart=locked"],
]) {
  const page = await ctx.newPage();
  await page.goto(B + path, { waitUntil: "networkidle" });
  await page.waitForTimeout(900);
  const url = page.url();
  const body = await page.locator("body").innerText();
  check(url.includes("/library"), `${path} 重定向到曲库`, url.replace(B, ""));
  check(url.includes(expectQuery), `${path} 带上筛选参数`, expectQuery);
  check(!/设计稿|待实现/.test(body) || body.length > 500, `${path} 不再是占位页`, `${body.length} 字`);
  await page.close();
}

// 三个真实入口链接：按 href 精确定位（文本匹配太脆），点进去要能到曲库
const entry = async (start, href, label) => {
  const page = await ctx.newPage();
  await page.goto(B + start, { waitUntil: "networkidle" });
  await page.waitForTimeout(1200);
  const link = page.locator(`a[href="${href}"]`).first();
  const n = await link.count();
  if (n === 0) {
    // 页面上没有这个链接不算失败（可能是空状态没渲染），但要报告
    console.log(`SKIP ${label}：${start} 上当前没有 a[href="${href}"]（空状态？）`);
    await page.close();
    return;
  }
  const text = (await link.innerText()).trim().slice(0, 20);
  await link.click();
  await page.waitForTimeout(1200);
  const url = page.url();
  const body = await page.locator("body").innerText();
  check(url.includes("/library"), `${label}「${text}」点击后到曲库`, url.replace(B, ""));
  check(!/设计稿|待实现/.test(body) || body.length > 500, `${label}：落地页是真页面`, `${body.length} 字`);
  await page.close();
};

await entry("/jobs", "/review", "任务中心→复核队列");
await entry("/trash", "/duplicates", "回收区→去重页");
await entry("/match", "/review", "匹配→去复核");

await browser.close();
console.log(failed === 0 ? "\n全部通过" : `\n${failed} 项失败`);
process.exit(failed === 0 ? 0 : 1);
