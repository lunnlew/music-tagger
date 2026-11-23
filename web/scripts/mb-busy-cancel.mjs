const B = "http://127.0.0.1:8093";
const j = (r) => r.text().then((t) => { try { return JSON.parse(t); } catch { return t; } });
const login = await fetch(B + "/api/login", {
  method: "POST",
  headers: { "content-type": "application/json" },
  body: JSON.stringify({ password: "music" }),
});
const cookie = (login.headers.get("set-cookie") || "").split(";")[0];
const H = { cookie, "content-type": "application/json", origin: B };
const post = (p) => fetch(B + p, { method: "POST", headers: H }).then(async (r) => ({ status: r.status, body: await r.text() }));
const get = (p) => fetch(B + p, { headers: H }).then(j);

console.log("触发 recheck（MB 503）", JSON.stringify(await post("/api/scrape/recheck")).slice(0, 100));

// 等它进入「等待冷却」状态（error 里有字样）
let job;
for (let i = 0; i < 40; i++) {
  await new Promise((r) => setTimeout(r, 500));
  const list = await get("/api/jobs");
  const arr = Array.isArray(list) ? list : list.items || list.jobs || [];
  job = arr.find((x) => String(x.kind || "").startsWith("scrape") && x.status === "running");
  if (job && (job.error || "").includes("繁忙")) break;
}
console.log(`进入等待: status=${job?.status} error=${JSON.stringify((job?.error || "").slice(0, 40))}`);

const t0 = Date.now();
const res = await post(`/api/jobs/${job.id}/pause`);
console.log("pause:", res.status, JSON.stringify(res.body).slice(0, 80));

let lat = null;
for (let i = 0; i < 80; i++) {
  await new Promise((r) => setTimeout(r, 250));
  const list = await get("/api/jobs");
  const arr = Array.isArray(list) ? list : list.items || list.jobs || [];
  const cur = arr.find((x) => x.id === job.id);
  if (cur && cur.status !== "running") {
    lat = (Date.now() - t0) / 1000;
    console.log(`✅ 暂停生效: ${lat.toFixed(2)}s -> status=${cur.status}`);
    break;
  }
}
if (lat === null) console.log("❌ 20 秒内仍未停下");
