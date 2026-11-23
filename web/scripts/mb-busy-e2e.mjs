// 复现 T53：MB 503 期间任务应保持 running 并自动续跑，而不是 paused
const B = "http://127.0.0.1:8093";
const j = (r) => r.text().then((t) => { try { return JSON.parse(t); } catch { return t; } });

const login = await fetch(B + "/api/login", {
  method: "POST",
  headers: { "content-type": "application/json" },
  body: JSON.stringify({ password: "music" }),
});
const cookie = (login.headers.get("set-cookie") || "").split(";")[0];
const H = { cookie, "content-type": "application/json", origin: B };
const post = (p, body) => fetch(B + p, { method: "POST", headers: H, body: body ? JSON.stringify(body) : undefined }).then(j);
const get = (p) => fetch(B + p, { headers: H }).then(j);

// 1) 先算指纹（recheck 只挑有 chromaprint 的曲目）
console.log("== 触发指纹扫描 ==");
console.log(JSON.stringify(await post("/api/fingerprint/scan")).slice(0, 160));
let fp;
for (let i = 0; i < 60; i++) {
  fp = await get("/api/fingerprint/state");
  if (i % 5 === 0) console.log(`  指纹: done=${fp.done} pending=${fp.pending} total=${fp.total}`);
  if (fp.pending === 0 && fp.done > 0) break;
  await new Promise((r) => setTimeout(r, 2000));
}
console.log("指纹结果:", JSON.stringify(fp).slice(0, 200));

// 2) 触发批量重查（此时 MB 桩返回 503）
console.log("\n== 触发 /api/scrape/recheck（MB 正在 503）==");
console.log(JSON.stringify(await post("/api/scrape/recheck")).slice(0, 200));

// 3) 观察 job：状态应保持 running，error 里写等待秒数
const seen = [];
for (let i = 0; i < 90; i++) {
  const jobs = await get("/api/jobs");
  const list = Array.isArray(jobs) ? jobs : jobs.items || jobs.jobs || [];
  const job = list.find((x) => String(x.kind || "").startsWith("scrape"));
  if (job) {
    const key = `${job.status}|${job.error || ""}`;
    if (!seen.some((s) => s.key === key)) {
      seen.push({ key, at: i * 2 });
      console.log(`  [${i * 2}s] status=${job.status} progress=${job.progress}/${job.total} error=${JSON.stringify((job.error || "").slice(0, 60))}`);
    }
    if (["done", "failed", "cancelled"].includes(job.status)) break;
  }
  await new Promise((r) => setTimeout(r, 2000));
}

// 4) 最终状态
const jobs = await get("/api/jobs");
const list = Array.isArray(jobs) ? jobs : jobs.items || jobs.jobs || [];
const job = list.find((x) => String(x.kind || "").startsWith("scrape"));
console.log("\n最终 job:", JSON.stringify(job).slice(0, 260));
const props = await get("/api/scrape/proposals");
const items = props.items || props.proposals || props;
console.log("建议条数:", Array.isArray(items) ? items.length : "?", "| 其中失败:",
  Array.isArray(items) ? items.filter((p) => String(p.payload || "").includes('"ok":false')).length : "?");
