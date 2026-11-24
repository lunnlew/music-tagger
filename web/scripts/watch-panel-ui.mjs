import { chromium } from "playwright";
import { writeFileSync, unlinkSync, existsSync } from "node:fs";

const B = "http://127.0.0.1:8093";
const ROOT = "D:\\workspace\\music-tagger\\target\\cov-music";
let failed = 0;
const check = (ok, label, extra = "") => {
  if (!ok) failed++;
  console.log(`${ok ? "PASS" : "FAIL"} ${label}${extra ? ` (${extra})` : ""}`);
};

const j = (r) => r.text().then((t) => { try { return JSON.parse(t); } catch { return t; } });
const sleep = (ms) => new Promise((x) => setTimeout(x, ms));

// 开监听（间隔 30s 是最小值）
await fetch(B + "/api/watch/config", {
  method: "PUT", headers: { "content-type": "application/json" },
  body: JSON.stringify({ enabled: true, interval_sec: 30 }),
});
await fetch(B + "/api/watch/events/ack-all", { method: "POST" });

// 造一个新增文件
const added = `${ROOT}\\__watch_ui_test.flac`;
writeFileSync(added, existsSync(`${ROOT}\\Beyond - 冲开一切.flac`)
  ? require("node:fs").readFileSync(`${ROOT}\\Beyond - 冲开一切.flac`)
  : "x");
console.log("已放测试文件，等 70 秒…");
await sleep(70000);

const browser = await chromium.launch({ headless: true });
const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
const page = await ctx.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(String(e)));
page.on("console", (m) => { if (m.type() === "error") errors.push(m.text()); });

await page.goto(B + "/settings-tuning", { waitUntil: "networkidle" });
await page.waitForTimeout(2000);

const body = await page.locator("body").innerText();
check(/File watching|文件监听/.test(body), "设置页有「文件监听」面板");
check(/Last check|上次检查/.test(body), "显示上次检查时间");
check(/__watch_ui_test/.test(body), "列出检测到的变化文件");

// 页面上配置项也在（自动渲染的 watch.enabled / interval）
check(/Enable file watching|启用文件监听/.test(body), "配置项「启用文件监听」已渲染");
check(/Poll interval|轮询间隔/.test(body), "配置项「轮询间隔」已渲染");

// 点「全部确认」
const ackAll = page.locator("button", { hasText: /Ack all|全部确认/ }).first();
if ((await ackAll.count()) > 0) {
  await ackAll.click();
  await page.waitForTimeout(1500);
  const after = await fetch(B + "/api/watch/events").then(j);
  check((after.items || []).length === 0, "全部确认后待处理清零");
} else {
  check(false, "找不到「全部确认」按钮");
}

console.log("控制台错误:", errors.length ? errors.slice(0, 2).join(" | ") : "无");
await browser.close();

// 收尾
if (existsSync(added)) unlinkSync(added);
await fetch(B + "/api/watch/config", {
  method: "PUT", headers: { "content-type": "application/json" },
  body: JSON.stringify({ enabled: false }),
});
await fetch(B + "/api/watch/events/ack-all", { method: "POST" });

console.log(failed === 0 ? "\n全部通过" : `\n${failed} 项失败`);
process.exit(failed === 0 ? 0 : 1);
