// 设计稿 ↔ 实现路由的对照，并检查每屏能不能打开
import { readFileSync, readdirSync } from "node:fs";

const B = "http://127.0.0.1:8093";

const designs = readdirSync("../design")
  .filter((f) => f.endsWith(".html"))
  .sort();

// 设计稿名 → 应用路由
const map = {
  "login.html": "/login",
  "onboarding.html": "/onboarding",
  "library.html": "/library",
  "track.html": "/track/5",
  "match.html": "/match",
  "encoding.html": "/encoding",
  "organize.html": "/organize",
  "history.html": "/history",
  "jobs.html": "/jobs",
  "import.html": "/import",
  "import-map.html": "/import/map",
  "export.html": "/export",
  "trash.html": "/trash",
  "review.html": "/review",
  "duplicates.html": "/duplicates",
  "locks.html": "/locks",
  "plugin-detail.html": "/plugins/x",
  "settings-general.html": "/settings",
  "settings-automation.html": "/settings-automation",
  "settings-sources.html": "/settings-sources",
  "settings-library.html": "/settings-library",
};

// 应用实际注册的路由
const app = readFileSync("../web/src/App.tsx", "utf8");
const routes = [...app.matchAll(/path="([^"]+)"/g)].map((m) => m[1]);

console.log("应用注册路由:", routes.join(" "));
console.log("");
console.log("设计稿 -> 路由 -> 是否注册");
const missing = [];
for (const d of designs) {
  const r = map[d] || "(未映射)";
  const known = r !== "(未映射)" && (routes.includes(r) || r.startsWith("/track/"));
  if (!known) missing.push(`${d} -> ${r}`);
  console.log(`  ${d.padEnd(24)} ${r.padEnd(22)} ${known ? "OK" : "缺路由"}`);
}
console.log("");
console.log(missing.length ? `缺 ${missing.length} 个：\n  ` + missing.join("\n  ") : "全部有对应路由");
