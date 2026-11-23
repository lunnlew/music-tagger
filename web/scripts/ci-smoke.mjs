// CI 冒烟：不依赖外网，覆盖「扫描 → 列表 → 封面增删 → 缺封面计数」全链路。
// 用法：BASE=http://127.0.0.1:8092 node scripts/ci-smoke.mjs
import { chromium } from "playwright";

const B = process.env.BASE || "http://127.0.0.1:8092";
const PASS = process.env.MT_PASSWORD || "music";
let failed = 0;
const check = (ok, label, extra = "") => {
  if (!ok) failed++;
  console.log(`${ok ? "PASS" : "FAIL"} ${label}${extra ? ` (${extra})` : ""}`);
};

const login = await fetch(B + "/api/login", {
  method: "POST",
  headers: { "content-type": "application/json" },
  body: JSON.stringify({ password: PASS }),
});
const cookie = (login.headers.get("set-cookie") || "").split(";")[0];
const H = { cookie, "content-type": "application/json", origin: B };
const get = (p) => fetch(B + p, { headers: H });
const jget = (p) => get(p).then((r) => r.json());

// counts 有 3 秒 TTL 缓存（设计如此），写入后要轮询等它可见
async function waitCounts(libId, want, timeoutMs = 8000) {
  const t0 = Date.now();
  let last = null;
  while (Date.now() - t0 < timeoutMs) {
    last = await jget(`/api/libraries/${libId}/counts`);
    if (want(last)) return { ok: true, value: last, ms: Date.now() - t0 };
    await new Promise((r) => setTimeout(r, 400));
  }
  return { ok: false, value: last, ms: Date.now() - t0 };
}

// 1) 库：服务端不会自动登记，冒烟自己建一个（CI 里 /music 指向 fixtures）
const listOf = (x) => (Array.isArray(x) ? x : x.items || x.libraries || []);
let libs = listOf(await jget("/api/libraries"));
if (libs.length === 0) {
  const created = await fetch(B + "/api/libraries", {
    method: "POST",
    headers: H,
    body: JSON.stringify({ name: "CI 测试库", base_dir: "/music" }),
  }).then(async (r) => ({ ok: r.ok, status: r.status, body: await r.text() }));
  check(created.ok, "创建测试库", `HTTP ${created.status} ${created.body.slice(0, 80)}`);
  libs = listOf(await jget("/api/libraries"));
}
const lib = libs[0];
check(!!lib, "存在可用的库", lib ? `id=${lib.id}` : "无");
if (!lib) process.exit(1);

// 2) 扫描 fixtures
const scan = await fetch(B + "/api/scan", {
  method: "POST",
  headers: H,
  body: JSON.stringify({ library_id: lib.id, full: true }),
}).then((r) => r.json());
check(!!scan.job_id, "扫描任务已创建", `job=${scan.job_id}`);

let tracks = [];
for (let i = 0; i < 60; i++) {
  await new Promise((r) => setTimeout(r, 1000));
  const page = await jget(`/api/tracks?library_id=${lib.id}&limit=50`);
  tracks = page.items || [];
  if (tracks.length >= 4) break;
}
check(tracks.length >= 4, "扫描出 4 首测试曲目", `实际 ${tracks.length}`);
if (tracks.length < 4) process.exit(1);

const albums = [...new Set(tracks.map((t) => t.album).filter(Boolean))];
check(albums.length === 3, "专辑数正确（3 张）", albums.join(" / "));

// 3) 初始全部缺封面
const counts0 = await jget(`/api/libraries/${lib.id}/counts`);
check(counts0.no_cover >= 4, "初始「缺封面」计数正确", `no_cover=${counts0.no_cover}`);

// 4) 上传封面（1x1 PNG，纯本地，不联网）
const png = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
  "base64",
);
const t0 = tracks[0];
const put = await fetch(B + `/api/tracks/${t0.id}/cover`, {
  method: "POST",
  headers: { cookie, "content-type": "image/png", origin: B },
  body: png,
});
check(put.ok, "上传封面成功", `HTTP ${put.status}`);

// 5) 列表里该曲有封面，且封面接口带长缓存
const after = await jget(`/api/tracks?library_id=${lib.id}&limit=50`);
const t0after = (after.items || []).find((t) => t.id === t0.id);
check(t0after?.has_cover === true, "列表标记该曲已有封面");

const cov = await get(`/api/tracks/${t0.id}/cover?t=1`);
const cc = cov.headers.get("cache-control") || "";
check(cov.ok && (cov.headers.get("content-type") || "").startsWith("image/"), "封面接口返回图片", cov.headers.get("content-type"));
check(cc.includes("immutable"), "封面响应带 immutable 缓存", cc);

// 6) 缺封面计数应减 1
const c1 = await waitCounts(lib.id, (c) => c.no_cover === counts0.no_cover - 1);
check(
  c1.ok,
  "缺封面计数 -1（3 秒缓存内可见）",
  `${counts0.no_cover} -> ${c1.value?.no_cover}，用时 ${c1.ms}ms`,
);

// 7) smart=no_cover 过滤不再包含该曲
const filtered = await jget(`/api/tracks?library_id=${lib.id}&smart=no_cover&limit=50`);
const inFiltered = (filtered.items || []).some((t) => t.id === t0.id);
check(!inFiltered, "「缺封面」筛选已排除该曲");

// 8) 删除封面后计数复原
const del = await fetch(B + `/api/tracks/${t0.id}/cover`, { method: "DELETE", headers: H });
check(del.ok, "删除封面成功", `HTTP ${del.status}`);
const c2 = await waitCounts(lib.id, (c) => c.no_cover === counts0.no_cover);
check(c2.ok, "缺封面计数复原", `no_cover=${c2.value?.no_cover}，用时 ${c2.ms}ms`);

// 9) 浏览器里列表能渲染（占位/缩略图都算通过）
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
const errs = [];
page.on("pageerror", (e) => errs.push(e.message.slice(0, 120)));
await page.goto(B + "/login", { waitUntil: "networkidle" });
await page.fill("input[type='password']", PASS);
for (const b of await page.$$("button")) {
  const t = (await b.textContent())?.trim();
  if (t === "登录" || t === "Sign in") {
    await b.click();
    break;
  }
}
await page.waitForTimeout(2000);
await page.goto(B + "/library", { waitUntil: "networkidle" });
await page.waitForTimeout(2000);
// 行内封面槽位（有图或占位）数量 = 渲染出的曲目行数
const rows = await page.locator(".row-cover, .row-cover-none").count();
check(rows >= 4, "列表渲染出曲目行", `${rows} 行`);
check(errs.length === 0, "页面无 JS 错误", errs.slice(0, 2).join(" | "));
await browser.close();

console.log(failed === 0 ? "\n冒烟全部通过" : `\n${failed} 项失败`);
process.exit(failed === 0 ? 0 : 1);
