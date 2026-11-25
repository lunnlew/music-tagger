const B = "http://127.0.0.1:8093";
const j = (r) => r.text().then((t) => { try { return JSON.parse(t); } catch { return t; } });
let failed = 0;
const check = (ok, label, extra = "") => {
  if (!ok) failed++;
  console.log(`${ok ? "PASS" : "FAIL"} ${label}${extra ? ` (${extra})` : ""}`);
};

const all = await fetch(B + "/api/tracks?library_id=1&limit=30").then(j);
const act = (all.items || []).filter((x) => x.status === "active");
const id = act[0].id;

// 批量动作：给 comment 设个值 → origin 应为 "batch"
await fetch(B + "/api/batch/run", {
  method: "POST", headers: { "content-type": "application/json" },
  body: JSON.stringify({ track_ids: [id], actions: [{ field: "comment", op: "set", value: "审计来源测试" }] }),
}).then(j);
let v = await fetch(B + `/api/tracks/${id}/versions`).then(j);
check(v.items?.[0]?.decision?.origin === "batch", "批量动作记 origin=batch", String(v.items?.[0]?.decision?.origin));

// 文件名补全：清掉 artist 再补 → origin 应为 "name-to-tag"
await fetch(B + "/api/patches", {
  method: "POST", headers: { "content-type": "application/json" },
  body: JSON.stringify({
    track_id: id,
    changes: [{ field: "artist", from: null, to: null }],
    source: { kind: "User" },
    request_id: "clear-artist-" + Date.now(),
  }),
}).then(j);
await fetch(B + "/api/name-to-tag/apply", {
  method: "POST", headers: { "content-type": "application/json" },
  body: JSON.stringify({ track_ids: [id] }),
}).then(j);
v = await fetch(B + `/api/tracks/${id}/versions`).then(j);
const origins = (v.items || []).slice(0, 4).map((x) => x.decision?.origin ?? null);
console.log("最近几条 origin:", JSON.stringify(origins));
check(origins.includes("name-to-tag"), "文件名补全记 origin=name-to-tag");

console.log(failed === 0 ? "\n全部通过" : `\n${failed} 项失败`);
process.exit(failed === 0 ? 0 : 1);
