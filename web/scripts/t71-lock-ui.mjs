// T71 界面验证：曲目页锁定按钮 + 解锁
import { chromium } from "playwright";

const B = process.env.BASE || "http://127.0.0.1:8092";
const PASS = process.env.MT_PASSWORD || "music";

// 登录拿 cookie
const login = await fetch(B + "/api/login", {
  method: "POST",
  headers: { "content-type": "application/json" },
  body: JSON.stringify({ password: PASS }),
});
const cookie = (login.headers.get("set-cookie") || "").split(";")[0];

// 选一首曲目
const H = { cookie, origin: B };
const tracks = await fetch(B + "/api/tracks?library_id=1&limit=1", { headers: H }).then((r) => r.json());
const t = (tracks.items || [])[0];
console.log("曲目:", t.id, t.rel_path);

// 先清掉这首歌的锁
const locks = await fetch(B + "/api/locks", { headers: H }).then((r) => r.json());
for (const l of locks.items || []) {
  if (String(l.target_key) === String(t.id)) {
    await fetch(B + "/api/locks/" + l.id + "/release", {
      method: "POST",
      headers: { ...H, "content-type": "application/json" },
      body: JSON.stringify({ owner: l.owner }),
    });
  }
}

const browser = await chromium.launch({ headless: true });
const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
await ctx.addCookies([{ name: cookie.split("=")[0], value: cookie.split("=").slice(1).join("="), url: B }]);
const page = await ctx.newPage();

const errors = [];
page.on("console", (m) => { if (m.type() === "error") errors.push(m.text()); });
page.on("pageerror", (e) => errors.push(String(e)));

await page.goto(B + "/track/" + t.id, { waitUntil: "networkidle" });
await page.waitForTimeout(1000);

// 找锁定按钮
const lockBtn = page.locator('button[aria-pressed]').first();
const count = await lockBtn.count();
console.log("锁定按钮存在:", count > 0);
if (count === 0) {
  console.log("FAIL 找不到锁定按钮");
  await browser.close();
  process.exit(1);
}

console.log("初始文字:", (await lockBtn.textContent())?.trim());
const pressedBefore = await lockBtn.getAttribute("aria-pressed");

// 点锁定
await lockBtn.click();
await page.waitForTimeout(800);
const pressedAfter = await lockBtn.getAttribute("aria-pressed");
const textAfter = (await lockBtn.textContent())?.trim();
console.log("点击后:", textAfter, "| aria-pressed:", pressedBefore, "→", pressedAfter);

const ok =
  pressedBefore === "false" &&
  pressedAfter === "true" &&
  (textAfter?.includes("已锁定") || textAfter?.includes("Locked"));
console.log(ok ? "PASS 锁定按钮工作" : "FAIL 锁定按钮状态不对");

// API 确认锁真的加上了
const locks2 = await fetch(B + "/api/locks", { headers: H }).then((r) => r.json());
const found = (locks2.items || []).some(
  (l) => l.scope === "track" && String(l.target_key) === String(t.id),
);
console.log(found ? "PASS API 确认锁已加上" : "FAIL API 里没找到锁");

// 再点解锁
await lockBtn.click();
await page.waitForTimeout(800);
const pressedFinal = await lockBtn.getAttribute("aria-pressed");
console.log("解锁后 aria-pressed:", pressedFinal);
console.log(pressedFinal === "false" ? "PASS 解锁工作" : "FAIL 解锁状态不对");

// 清理
const locks3 = await fetch(B + "/api/locks", { headers: H }).then((r) => r.json());
for (const l of locks3.items || []) {
  if (String(l.target_key) === String(t.id)) {
    await fetch(B + "/api/locks/" + l.id + "/release", {
      method: "POST",
      headers: { ...H, "content-type": "application/json" },
      body: JSON.stringify({ owner: l.owner }),
    });
  }
}

console.log("控制台错误数:", errors.length);
if (errors.length) console.log(errors.slice(0, 3).join("\n"));

await browser.close();
