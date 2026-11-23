// T52 接缝检查：批量补封面时能否选择「同时写入音频」（默认关）。
//
// 断言用户可见行为 + 请求体，不依赖组件内部结构：
//   1) 预览横幅里有「同时写入音频」开关，默认未勾选；
//   2) 不勾选执行 → POST /api/covers/fill 的 embed 为 false；
//   3) 勾选后执行 → embed 为 true。
//
// 每次运行前先把库里所有封面删掉，保证可重复（否则第一次就把封面补完了）。
// 用法：BASE=http://127.0.0.1:8092 node scripts/fill-embed-check.mjs
import { chromium } from "playwright";

const B = process.env.BASE || "http://127.0.0.1:8092";
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
const fails = [];
const check = (ok, msg) => {
  console.log(`${ok ? "PASS" : "FAIL"} ${msg}`);
  if (!ok) fails.push(msg);
};

try {
  await page.goto(B + "/login", { waitUntil: "networkidle" });
  await page.fill("input[type='password']", "music");
  for (const b of await page.$$("button")) {
    const t = (await b.textContent())?.trim();
    if (t === "登录" || t === "Sign in") {
      await b.click();
      break;
    }
  }
  await page.waitForTimeout(2000);

  // 预处理：删掉所有封面，让「补封面」每次都有活干
  const api = page.request;
  // Cookie 鉴权的写请求要求 Origin，否则被 CSRF 拦成 403
  const OH = { Origin: B };
  const libs = await (await api.get(B + "/api/libraries")).json();
  const lib = libs[0];
  const tracks = await (await api.get(`${B}/api/tracks?library_id=${lib.id}&limit=200`)).json();
  console.log(`预处理：库内 ${tracks.items?.length ?? 0} 首，准备清空封面`);
  for (const t of tracks.items ?? []) {
    await api.delete(`${B}/api/tracks/${t.id}/cover`, { headers: OH });
  }
  console.log(`预处理：删除 ${tracks.items?.length ?? 0} 首的封面`);

  await page.goto(B + "/library", { waitUntil: "networkidle" });
  await page.waitForTimeout(1500);

  const bodies = [];
  page.on("request", (req) => {
    if (req.url().includes("/api/covers/fill") && req.method() === "POST") {
      try {
        bodies.push(JSON.parse(req.postData() || "{}"));
      } catch {
        bodies.push({});
      }
    }
  });

  // ---- 第一次：不勾选 ----
  await page.getByRole("button", { name: /补封面|Fill covers/ }).first().click();
  // dry-run 要查 CAA/iTunes，可能几秒；等开关出现而不是死等固定时间
  const appeared = await page
    .locator("[data-testid='fill-embed']")
    .first()
    .waitFor({ timeout: 30000 })
    .then(() => true)
    .catch(() => false);
  check(appeared, "预览横幅里有「同时写入音频」开关");
  if (appeared) {
    check((await page.locator("[data-testid='fill-embed']").first().isChecked()) === false, "开关默认关闭");
  }

  const exec1 = page.getByRole("button", { name: /^执行$|^Apply$/ }).first();
  if (await exec1.count()) {
    await exec1.click();
    await page.waitForTimeout(25000);
  }
  const first = bodies[bodies.length - 1] || {};
  check(first.embed === false || first.embed === undefined, `未勾选时 embed=false（实际 ${JSON.stringify(first.embed)}）`);

  // ---- 第二次：勾选 ----
  // 先清掉上一轮存下的封面，否则库里没活干、预览不会出现
  for (const t of tracks.items ?? []) {
    await api.delete(`${B}/api/tracks/${t.id}/cover`, { headers: OH });
  }
  await page.reload({ waitUntil: "networkidle" });
  await page.waitForTimeout(1500);
  await page.getByRole("button", { name: /补封面|Fill covers/ }).first().click();
  const hasPreview = await page
    .waitForFunction(
      () => [...document.querySelectorAll(".err-banner")].some((e) => /可补|Can fill/i.test(e.textContent || "")),
      { timeout: 20000 },
    )
    .then(() => true)
    .catch(() => false);
  check(hasPreview, "第二次仍可预览（说明上一次只在本地存了封面，可重复补）");
  if (hasPreview) {
    await page.locator("[data-testid='fill-embed']").first().check().catch(() => {});
    const exec2 = page.getByRole("button", { name: /^执行$|^Apply$/ }).first();
    if (await exec2.count()) {
      await exec2.click();
      await page.waitForTimeout(30000);
    }
    const last = bodies[bodies.length - 1] || {};
    check(last.embed === true, `勾选后 embed=true（实际 ${JSON.stringify(last.embed)}）`);
  }
} finally {
  console.log(`\n结果：${fails.length === 0 ? "全部通过" : fails.length + " 项失败"}`);
  if (fails.length) console.log(fails.map((f) => " - " + f).join("\n"));
  await browser.close();
  process.exit(fails.length === 0 ? 0 : 1);
}
