// 字段级锁界面验证：锁图标按钮、只读、字段级拦截、解锁、操作记录
import { chromium } from "playwright";

const B = "http://127.0.0.1:8093";
let failed = 0;
const check = (ok, label, extra = "") => {
  if (!ok) failed++;
  console.log(`${ok ? "PASS" : "FAIL"} ${label}${extra ? ` (${extra})` : ""}`);
};

const tracks = await fetch(B + "/api/tracks?library_id=1&limit=1").then((r) => r.json());
const tid = tracks.items[0].id;

// 先清掉该曲目的字段锁
const ls = await fetch(B + "/api/locks").then((r) => r.json());
for (const l of ls.items || []) {
  if (String(l.target_key || "").startsWith(`${tid}:`)) {
    await fetch(B + "/api/locks/" + l.id + "/release", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ owner: l.owner }),
    });
  }
}

const browser = await chromium.launch({ headless: true });
const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
const page = await ctx.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(String(e)));
page.on("console", (m) => { if (m.type() === "error") errors.push(m.text()); });

await page.goto(B + "/track/" + tid, { waitUntil: "networkidle" });
await page.waitForTimeout1200?.() ?? await page.waitForTimeout(1200);

const lockBtns = page.locator(".field-lock");
const n = await lockBtns.count();
check(n >= 8, "每个可编辑字段都有锁按钮", `${n} 个`);

// 未锁时标题输入框可写
const titleInput = page.locator('.field-lock-wrap:has(.field-lock) input').first();
check(!(await titleInput.getAttribute("readonly")), "未锁时标题可编辑");

// 点第一个锁（标题）
await lockBtns.first().click();
await page.waitForTimeout(900);

const pressed = await lockBtns.first().getAttribute("aria-pressed");
check(pressed === "true", "点击后进入「已锁定」", `aria-pressed=${pressed}`);
check(await titleInput.getAttribute("readonly") !== null, "锁定后输入框只读");
check(
  !!(await lockBtns.first().getAttribute("class"))?.includes("on"),
  "锁定态有 on 样式（高亮）",
);

// API 确认
const ls2 = await fetch(B + "/api/locks").then((r) => r.json());
const created = (ls2.items || []).find(
  (l) => l.scope === "field" && l.target_key === `${tid}:title`,
);
check(!!created, "API 里确实有这条字段锁", created ? created.target_key : "");

// 尝试直接 API 写被锁字段：应被跳过
const w = await fetch(B + "/api/patches", {
  method: "POST",
  headers: { "content-type": "application/json" },
  body: JSON.stringify({
    track_id: tid,
    changes: [{ field: "title", from: null, to: "SHOULD_NOT_APPLY" }],
    source: { kind: "User" },
    request_id: "ui-lock-" + Date.now(),
  }),
}).then((r) => r.json());
check(
  w.outcome === "skipped" && (w.skipped || []).some((s) => s.reason === "locked:field"),
  "写入被字段锁拦下",
  JSON.stringify(w.skipped || []),
);

// 解锁
await lockBtns.first().click();
await page.waitForTimeout(900);
check((await lockBtns.first().getAttribute("aria-pressed")) === "false", "再点变回未锁");
check(await titleInput.getAttribute("readonly") === null, "解锁后输入框可编辑");

// 操作记录区块
const opsBlock = page.locator("text=/Recently skipped|最近被跳过/");
const hasOps = (await opsBlock.count()) > 0;
check(hasOps, "侧栏出现「最近被跳过」操作记录");

console.log("控制台错误:", errors.length ? errors.slice(0, 2).join(" | ") : "无");
await browser.close();
console.log(failed === 0 ? "\n全部通过" : `\n${failed} 项失败`);
process.exit(failed === 0 ? 0 : 1);
