// 验证：任务中心 / 库页能看到「重复目录」这项
import { chromium } from "playwright";

const BASE = process.env.BASE || "http://127.0.0.1:18088";

const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
const errors = [];
page.on("console", (m) => {
  if (m.type() === "error") errors.push(m.text());
});

let ok = 0;
let bad = 0;
const check = (name, cond, detail = "") => {
  if (cond) {
    ok++;
    console.log(`PASS ${name}`);
  } else {
    bad++;
    console.log(`FAIL ${name} ${detail}`);
  }
};

// 1) 任务中心：结果里应有「重复目录」
await page.goto(`${BASE}/jobs`, { waitUntil: "networkidle" });
await page.waitForTimeout(1500);
const jobsText = await page.locator("body").innerText();
check("任务中心打开无报错", errors.length === 0, errors.join(" | "));
check("任务中心能看到任务列表", /scan|扫描/i.test(jobsText), jobsText.slice(0, 120));

// 详情是点左侧任务行打开的抽屉；点到 #2（payload 里 case_aliases=1）为止
await page.goto(`${BASE}/jobs`, { waitUntil: "networkidle" });
await page.waitForTimeout(1200);
const rows = page.locator(".task-row");
const n = await rows.count();
let picked = false;
for (let i = 0; i < n; i++) {
  await rows.nth(i).click();
  await page.waitForTimeout(600);
  const t = await page.locator(".jobs-detail").innerText().catch(() => "");
  if (/#2\b/.test(t)) {
    picked = true;
    break;
  }
}
check("选中了任务 #2", picked, `共 ${n} 行`);
const detailText = await page.locator(".jobs-detail").innerText().catch(() => "");
const hasDup = /重复目录/.test(detailText);
check("详情里显示「重复目录」", hasDup, detailText.slice(0, 300));
if (hasDup) {
  const i = detailText.indexOf("重复目录");
  console.log("上下文:", JSON.stringify(detailText.slice(Math.max(0, i - 60), i + 60)));
  const cells = await page
    .locator(".result-cell")
    .allInnerTexts()
    .catch(() => []);
  console.log("结果格子:", JSON.stringify(cells));
  check(
    "重复目录数量为 1",
    cells.some((c) => c.includes("重复目录") && /(^|\D)1(\D|$)/.test(c)),
    JSON.stringify(cells),
  );
}

// 2) 库页：扫描完成提示的文案能取到（i18n key 存在）
await page.goto(`${BASE}/library`, { waitUntil: "networkidle" });
await page.waitForTimeout(1200);
check("库页无 JS 错误", errors.length === 0, errors.join(" | "));

await page.screenshot({ path: "target/jobs-dup.png", fullPage: false }).catch(() => {});
await browser.close();
console.log(`\n通过 ${ok}，失败 ${bad}`);
process.exit(bad === 0 ? 0 : 1);
