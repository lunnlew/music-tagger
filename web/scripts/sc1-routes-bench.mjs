// SC1 + 路由完整性：打开 21 条路由，记录控制台错误、是否 placeholder、是否 404；
// 并在 /library 上测滚动帧率。
import { chromium } from "playwright";

const B = process.env.MT_BASE || "http://127.0.0.1:8093";

const ROUTES = [
  ["/login", "登录", "login.html"],
  ["/onboarding", "添加音乐库", "onboarding.html"],
  ["/library", "曲库", "library.html"],
  ["/track/5", "编辑曲目", "track.html"],
  ["/match", "匹配", "match.html"],
  ["/review", "复核", "review.html"],
  ["/encoding", "编码修复", "encoding.html"],
  ["/organize", "整理归档", "organize.html"],
  ["/history", "历史版本", "history.html"],
  ["/jobs", "任务中心", "jobs.html"],
  ["/import", "导入", "import.html"],
  ["/import/map", "列映射", "import-map.html"],
  ["/export", "导出", "export.html"],
  ["/locks", "锁管理", "locks.html"],
  ["/duplicates", "重复文件", "duplicates.html"],
  ["/trash", "回收区", "trash.html"],
  ["/plugins/x", "插件详情", "plugin-detail.html"],
  ["/settings", "通用设置", "settings-general.html"],
  ["/settings-automation", "自动化设置", "settings-automation.html"],
  ["/settings-sources", "数据源设置", "settings-sources.html"],
  ["/settings-library", "库与根", "settings-library.html"],
];

const browser = await chromium.launch({ headless: true });
const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });

const rows = [];
for (const [path, name, design] of ROUTES) {
  const page = await ctx.newPage();
  const errors = [];
  page.on("pageerror", (e) => errors.push(String(e).slice(0, 120)));
  page.on("console", (m) => {
    if (m.type() === "error") errors.push(m.text().slice(0, 120));
  });

  let status = "?";
  let body = "";
  try {
    const resp = await page.goto(B + path, { waitUntil: "networkidle", timeout: 20000 });
    status = resp ? String(resp.status()) : "no-response";
    await page.waitForTimeout(700);
    body = await page.locator("body").innerText();
  } catch (e) {
    status = "ERR " + String(e).slice(0, 60);
  }

  // 占位页的特征：Placeholder 组件会写「设计稿」+ 「待实现」之类字样
  const isPlaceholder =
    /设计稿|尚未实现|待实现|placeholder|Placeholder/.test(body) &&
    body.replace(/\s/g, "").length < 400;

  rows.push({ path, name, design, status, isPlaceholder, textLen: body.length, errors });
  await page.close();
}

console.log("路由冒烟（1440×900）");
console.log("路径".padEnd(24) + "状态".padEnd(8) + "占位".padEnd(6) + "正文字数".padEnd(8) + "错误");
let placeholderCount = 0;
let errorCount = 0;
for (const r of rows) {
  if (r.isPlaceholder) placeholderCount++;
  if (r.errors.length) errorCount++;
  console.log(
    r.path.padEnd(24) +
      r.status.padEnd(8) +
      (r.isPlaceholder ? "是" : "—").padEnd(6) +
      String(r.textLen).padEnd(8) +
      (r.errors.length ? r.errors[0] : "无"),
  );
}

// ---- SC1：曲库滚动帧率 ----
const page = await ctx.newPage();
await page.goto(B + "/library", { waitUntil: "networkidle" });
await page.waitForTimeout(1200);
const fps = await page.evaluate(async () => {
  const scroller = document.querySelector(".tbl-wrap, .table-wrap, tbody") || document.scrollingElement;
  const frames = await new Promise((resolve) => {
    const stamps = [];
    let n = 0;
    function step(t) {
      stamps.push(t);
      if (scroller && scroller.scrollBy) scroller.scrollBy(0, 12);
      else window.scrollBy(0, 12);
      if (++n < 120) requestAnimationFrame(step);
      else resolve(stamps);
    }
    requestAnimationFrame(step);
  });
  const dts = [];
  for (let i = 1; i < frames.length; i++) dts.push(frames[i] - frames[i - 1]);
  const avg = dts.reduce((a, b) => a + b, 0) / dts.length;
  dts.sort((a, b) => a - b);
  const p95 = dts[Math.floor(dts.length * 0.95)];
  return {
    fps: Math.round((1000 / avg) * 10) / 10,
    p95FrameMs: Math.round(p95 * 10) / 10,
    slowFrames: dts.filter((d) => d > 33.4).length,
    frames: dts.length,
  };
});

console.log("");
console.log("SC1 滚动帧率:", JSON.stringify(fps));
console.log("");
console.log(`小结：占位页 ${placeholderCount} 个，有控制台错误的路由 ${errorCount} 个`);

await browser.close();
