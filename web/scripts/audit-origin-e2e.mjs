// 端到端：回退一次 → 历史里应出现「回退自 V-N」徽标；普通编辑不该有
import { chromium } from "playwright";

const B = "http://127.0.0.1:8093";
const j = (r) => r.text().then((t) => { try { return JSON.parse(t); } catch { return t; } });
let failed = 0;
const check = (ok, label, extra = "") => {
  if (!ok) failed++;
  console.log(`${ok ? "PASS" : "FAIL"} ${label}${extra ? ` (${extra})` : ""}`);
};

// 选一首文件还在的曲目
const all = await fetch(B + "/api/tracks?library_id=1&limit=30").then(j);
const track = (all.items || []).find((x) => x.status === "active");
if (!track) {
  console.log("没有 active 曲目，退出");
  process.exit(1);
}
const id = track.id;
console.log("用曲目:", id, track.rel_path);

// 取版本列表
const vers = await fetch(B + `/api/tracks/${id}/versions`).then(j);
const items = vers.items || [];
check(items.length > 0, "有版本记录", `${items.length} 条`);
if (items.length === 0) process.exit(1);

// 挑一个较早的版本回退
const target = items[items.length - 1];
console.log(`回退到 V-${target.id}`);

const rv = await fetch(B + `/api/tracks/${id}/revert/${target.id}`, { method: "POST" }).then(j);
check(rv.outcome === "written" || rv.outcome === "noop", "回退调用成功", rv.outcome);

// 再取版本列表：最新一条应带 origin=revert:<id>
const after = await fetch(B + `/api/tracks/${id}/versions`).then(j);
const newest = (after.items || [])[0];
console.log("最新版本 decision.origin =", JSON.stringify(newest?.decision?.origin));
check(
  String(newest?.decision?.origin || "").startsWith("revert:"),
  "最新版本记下了回退来源",
  String(newest?.decision?.origin),
);

// 界面上要能看见
const browser = await chromium.launch({ headless: true });
const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
const page = await ctx.newPage();
await page.goto(`${B}/history?track=${id}`, { waitUntil: "networkidle" });
await page.waitForTimeout(1800);
const body = await page.locator("body").innerText();
const m = body.match(/回退自 V-\d+|Reverted from V-\d+/);
check(!!m, "历史页显示回退来源徽标", m ? m[0] : "没找到");
await browser.close();

console.log(failed === 0 ? "\n全部通过" : `\n${failed} 项失败`);
process.exit(failed === 0 ? 0 : 1);
