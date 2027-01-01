/**
 * 批量刮削分批与汇总（#489 验收 2）。
 *
 * 钉住的是行为：16 首必须处理 16 首，不多不少；锁定项不占批次名额。
 * 旧实现 `selected.slice(0, 10)` 会让「选中 16、处理 10」通过——这里直接
 * 对切块结果求并集与总长，不看源码文本。
 */
import assert from "node:assert/strict";
import { test } from "node:test";
import {
  planScrapeBatches,
  summarizeScrapeRuns,
  summarizeAlbumShadow,
  createScrapeGate,
  runScrapePlan,
  SCRAPE_BATCH_MAX,
} from "../src/features/library/scrapeBatchPlan.ts";

const ids = (n) => Array.from({ length: n }, (_, i) => i + 1);
const flatten = (batches) => batches.flat();
/** 造一块「全部有建议且写成功」的结果。 */
const okRun = (sent, applied) => ({
  sent,
  items: sent.map((id) => ({ track_id: id, ok: true, proposals: [{ field: "title" }] })),
  applied,
  failed: 0,
});

test("16 首切成 10+6，全部覆盖且不重不漏", () => {
  const plan = planScrapeBatches(ids(16), new Set());
  assert.equal(plan.ids.length, 16);
  assert.deepEqual(
    plan.batches.map((b) => b.length),
    [10, 6],
    "16 首应为 10+6 两块",
  );
  assert.deepEqual(flatten(plan.batches), ids(16), "合起来必须正好是全部 16 首，顺序不变");
  assert.equal(plan.lockedCount, 0);
});

test("恰好 10 首只发一块，不多发空请求", () => {
  const plan = planScrapeBatches(ids(10), new Set());
  assert.equal(plan.batches.length, 1);
  assert.deepEqual(plan.batches[0], ids(10));
});

test("0 首不产生空批次", () => {
  const plan = planScrapeBatches([], new Set());
  assert.deepEqual(plan.batches, []);
  assert.deepEqual(plan.ids, []);
});

test("锁定项先剔除再切块：锁 3 首后剩下的 11 首仍能全部处理", () => {
  // 反例（旧实现同类错误）：先 slice(0,10) 再剔锁 → 只处理 7 首，且第 11–14 首被静默丢弃。
  const selected = ids(14);
  const locked = new Set(["2", "5", "9"]);
  const plan = planScrapeBatches(selected, locked);
  assert.equal(plan.ids.length, 11);
  assert.equal(plan.lockedCount, 3);
  assert.deepEqual(
    flatten(plan.batches),
    selected.filter((id) => !locked.has(String(id))),
    "剔除锁定项后剩下的 11 首必须全部出现在批次里",
  );
  assert.deepEqual(
    plan.batches.map((b) => b.length),
    [10, 1],
  );
});

test("非正数上限直接报错，不静默退化成单批", () => {
  assert.throws(() => planScrapeBatches(ids(3), new Set(), 0), RangeError);
  assert.throws(() => planScrapeBatches(ids(3), new Set(), -2), RangeError);
  assert.throws(() => planScrapeBatches(ids(3), new Set(), Number.NaN), RangeError);
});

test("上限与服务端 MAX 一致（10），改了这里就要改后端", () => {
  assert.equal(SCRAPE_BATCH_MAX, 10);
});

test("两块全部有建议并写成功：applied=16，skipped=0", () => {
  const runs = [okRun(ids(10), 10), okRun(ids(6).map((i) => i + 10), 6)];
  const s = summarizeScrapeRuns(runs, 16);
  assert.deepEqual(s, { applied: 16, skipped: 0, failed: 0, planned: 16, processed: 16 });
});

test("无建议 / ok=false 计 skipped，不冒充 applied", () => {
  const runs = [
    {
      sent: [1, 2, 3],
      items: [
        { track_id: 1, ok: true, proposals: [{ field: "title" }] },
        { track_id: 2, ok: true, proposals: [] },
        { track_id: 3, ok: false, proposals: [] },
      ],
      applied: 1,
      failed: 0,
    },
  ];
  const s = summarizeScrapeRuns(runs, 3);
  assert.equal(s.applied, 1);
  assert.equal(s.skipped, 2);
  assert.equal(s.processed, 3);
});

test("停止时只跑了第一块：processed=10，plan 仍是 16（界面据此说还有 6 首没处理）", () => {
  const s = summarizeScrapeRuns([okRun(ids(10), 10)], 16);
  assert.equal(s.applied, 10);
  assert.equal(s.processed, 10);
  assert.equal(s.planned, 16);
  // 未跑到的第二块不该被算成「跳过」——它们是「未处理」，由界面用 planned - processed 表达。
  assert.equal(s.skipped, 0);
});

test("服务端少返回曲目时按 sent 差补 skipped，不产生负数或虚高 applied", () => {
  const run = {
    sent: [1, 2, 3, 4],
    items: [{ track_id: 1, ok: true, proposals: [{ field: "title" }] }],
    applied: 1,
    failed: 0,
  };
  const s = summarizeScrapeRuns([run], 4);
  assert.equal(s.applied, 1);
  assert.equal(s.skipped, 3, "发出去但没回来的 3 首计 skipped");
  assert.equal(s.processed, 1);
});

test("一块都没跑成（异常）：applied=0，不虚报", () => {
  const s = summarizeScrapeRuns([], 10);
  assert.deepEqual(s, { applied: 0, skipped: 0, failed: 0, planned: 10, processed: 0 });
});

test("写入失败单独计 failed，不混进 skipped", () => {
  const items = [
    { track_id: 1, ok: true, proposals: [{ field: "title" }] },
    { track_id: 2, ok: true, proposals: [{ field: "title" }] },
  ];
  const s = summarizeScrapeRuns([{ sent: [1, 2], items, applied: 1, failed: 1 }], 2);
  assert.equal(s.applied, 1);
  assert.equal(s.failed, 1);
  assert.equal(s.skipped, 0);
});

// ---- #755：暂停 / 继续 / 停止 -------------------------------------------------

/**
 * 带超时的等待：变异成「停止不叫醒闸」时，用例必须**失败**而不是把整个
 * `node --test` 挂住（挂住等于没有证据，也跑不完门禁）。
 */
function withTimeout(promise, ms, what) {
  let timer;
  const timeout = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error(`超时 ${ms}ms：${what}`)), ms);
  });
  return Promise.race([promise, timeout]).finally(() => clearTimeout(timer));
}

/** 造一个可控的依赖：记录发出去了哪些块，并让 patch 全部成功。 */
function fakeDeps() {
  const sentBatches = [];
  const patched = [];
  return {
    sentBatches,
    patched,
    scrape: async (ids) => {
      sentBatches.push([...ids]);
      return {
        items: ids.map((id) => ({ track_id: id, ok: true, proposals: [{ field: "title" }] })),
      };
    },
    patch: async (it) => {
      patched.push(it.track_id);
    },
  };
}

/** 等到条件成立（避免用固定 sleep 让用例变脆）。 */
async function until(cond, what, timeoutMs = 2000) {
  const started = Date.now();
  while (!cond()) {
    if (Date.now() - started > timeoutMs) throw new Error(`等待超时：${what}`);
    await new Promise((r) => setTimeout(r, 1));
  }
}

test("#755 闸默认放行；暂停后不放行，继续后放行", async () => {
  const gate = createScrapeGate();
  assert.equal(gate.state(), "running");
  assert.equal(await gate.waitTurn(), true, "运行中直接放行");

  gate.pause();
  assert.equal(gate.state(), "paused");
  let settled = false;
  const pending = gate.waitTurn().then((v) => {
    settled = true;
    return v;
  });
  // 给微任务队列几拍：暂停期间必须**没有任何**结果（既不放行也不结束）。
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(settled, false, "暂停期间 waitTurn 必须挂住，不能偷偷放行");

  gate.resume();
  assert.equal(await withTimeout(pending, 1000, "继续后应放行"), true, "继续后放行");
  assert.equal(gate.state(), "running");
});

test("#755 停止不可逆：暂停中按停止会放行 false，之后的继续不再生效", async () => {
  const gate = createScrapeGate();
  gate.pause();
  const pending = gate.waitTurn();
  gate.stop();
  // 变异：stop() 不叫醒等待者 ⇒ 这句超时 ⇒ 用例失败（而不是把门禁挂死）。
  assert.equal(
    await withTimeout(pending, 1000, "暂停中被停止必须立刻醒来"),
    false,
    "暂停中被停止必须立刻醒来，不能永远等下去",
  );
  gate.resume();
  assert.equal(await withTimeout(gate.waitTurn(), 1000, "停止后不得被继续救回来"), false);
});

test("#755 暂停 → 继续 → 计数不丢：3 批只跑 2 批，第 2 批发完才暂停，恢复后跑完第 3 批", async () => {
  const plan = planScrapeBatches(ids(25), new Set()); // 10 + 10 + 5
  assert.deepEqual(plan.batches.map((b) => b.length), [10, 10, 5]);
  const gate = createScrapeGate();
  const deps = fakeDeps();
  // 第 2 批结束后让闸停在暂停上，模拟「用户在第 2 批跑完时点了暂停」
  const originalScrape = deps.scrape;
  deps.scrape = async (batch) => {
    const r = await originalScrape(batch);
    if (deps.sentBatches.length === 2) gate.pause();
    return r;
  };

  const done = runScrapePlan(plan, gate, deps);
  await until(() => deps.patched.length === 20, "前两批写完");
  // 暂停期间第 3 批不得发出——这是「暂停」与「一直跑」的唯一区别
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(deps.sentBatches.length, 2, "暂停后不得开始下一批");

  gate.resume();
  const out = await withTimeout(done, 2000, "继续后应跑完剩下的第 3 批");
  assert.equal(deps.sentBatches.length, 3, "继续后应跑完剩下的第 3 批");
  assert.equal(out.stopped, false, "全部批次跑完不算中断");
  // 计数不丢：三批的 applied 一直累加，没有被暂停打断成两段
  assert.equal(out.summary.applied, 25, "暂停/继续前后计数不得丢");
  assert.equal(out.summary.processed, 25);
  assert.equal(new Set(deps.patched).size, 25, "同一首不得被重复写入");
});

test("#755 暂停中直接停止：只保留已完成的块，summary 说的是真实进度", async () => {
  const plan = planScrapeBatches(ids(25), new Set());
  const gate = createScrapeGate();
  const deps = fakeDeps();
  const originalScrape = deps.scrape;
  deps.scrape = async (batch) => {
    const r = await originalScrape(batch);
    if (deps.sentBatches.length === 1) gate.pause();
    return r;
  };

  const done = runScrapePlan(plan, gate, deps);
  await until(() => deps.patched.length === 10, "第一批写完");
  await new Promise((r) => setTimeout(r, 10));
  gate.stop();
  // 变异：stop() 不叫醒等待者 ⇒ 这里超时 ⇒ 用例失败。
  const out = await withTimeout(done, 2000, "暂停中停止后应立即结束");
  assert.equal(out.stopped, true, "少跑了块 = 被中断");
  assert.equal(out.summary.applied, 10);
  assert.equal(out.summary.processed, 10);
  assert.equal(out.summary.planned, 25, "plan 仍是 25，界面据此说还有 15 首没处理");
  assert.equal(deps.sentBatches.length, 1, "停止后不得再发请求");
});

test("#755 停止发生在批间：剩余的块一个都不发，已写入的统计照旧", async () => {
  const plan = planScrapeBatches(ids(15), new Set()); // 10 + 5
  const gate = createScrapeGate();
  const deps = fakeDeps();
  const originalScrape = deps.scrape;
  deps.scrape = async (batch) => {
    const r = await originalScrape(batch);
    gate.stop();
    return r;
  };

  const out = await withTimeout(runScrapePlan(plan, gate, deps), 2000, "停在批间应正常收尾");
  assert.equal(deps.sentBatches.length, 1);
  assert.equal(out.stopped, true);
  assert.equal(out.summary.applied, 10);
  assert.equal(out.summary.planned, 15);
});

test("#755 全程不暂停、不停止：行为和旧循环一致（每批都发、每批都回报）", async () => {
  const plan = planScrapeBatches(ids(12), new Set());
  const gate = createScrapeGate();
  const deps = fakeDeps();
  const progress = [];
  deps.onProgress = (_runs, s) => progress.push(s.processed);

  const out = await withTimeout(runScrapePlan(plan, gate, deps), 2000, "无闸干预应跑完");
  assert.deepEqual(deps.sentBatches.map((b) => b.length), [10, 2]);
  assert.deepEqual(progress, [10, 12], "每块结束回报一次累计处理数");
  assert.equal(out.stopped, false);
  assert.equal(out.summary.applied, 12);
});

// ---- 迭代 11 / P1-2：写入被门控拦下要计 skipped，不冒充已刮削 --------------------

test("写入被门控拦下的曲目计 skipped，不冒充 applied", async () => {
  const plan = planScrapeBatches(ids(3), new Set());
  const gate = createScrapeGate();
  const deps = {
    scrape: async (batch) => ({
      items: batch.map((id) => ({ track_id: id, ok: true, score: 0.95, proposals: [{ field: "title" }] })),
    }),
    patch: async (it) => {
      if (it.track_id === 1) return { outcome: "skipped", skipped: [{ field: "title", reason: "policy:L1_fill_only" }] };
      if (it.track_id === 2)
        return { outcome: "written", skipped: [{ field: "title", reason: "policy:below_floor:0.90" }] };
      // 第 3 首只有字段锁跳过：与「全部接受」同口径，仍算已接受。
      return { outcome: "written", skipped: [{ field: "album", reason: "locked:field" }] };
    },
  };
  const out = await withTimeout(runScrapePlan(plan, gate, deps), 2000, "被门控的写入应正常收尾");
  assert.equal(out.summary.applied, 1, "只有字段锁跳过的第 3 首算已刮削");
  assert.equal(out.summary.skipped, 2, "整条 skipped 与带门控码的部分写入计 skipped");
  assert.equal(out.summary.failed, 0, "门控拦下不是写入失败");
  assert.equal(out.summary.processed, 3);
});

test("patch 仍不返回结果时按成功计（旧调用方兼容）", async () => {
  const plan = planScrapeBatches(ids(2), new Set());
  const gate = createScrapeGate();
  const deps = {
    scrape: async (batch) => ({
      items: batch.map((id) => ({ track_id: id, ok: true, proposals: [{ field: "title" }] })),
    }),
    patch: async () => undefined,
  };
  const out = await withTimeout(runScrapePlan(plan, gate, deps), 2000, "旧调用方应正常收尾");
  assert.equal(out.summary.applied, 2);
  assert.equal(out.summary.skipped, 0);
});

// ---------- 影子汇总（#15 AC2：批量完成提示里给「会改变多少条」） ----------

/** 造一块结果：`items` 是服务端返回的曲目，`shadow` 是响应里的跨组汇总（可省）。 */
const runWith = (items, shadow) => ({
  sent: items.map((i) => i.track_id),
  items,
  applied: 0,
  failed: 0,
  album_shadow: shadow,
});

test("#15 shadow 档：各块的跨组汇总相加，不是只取第一块", () => {
  // 12 首的专辑被切成 10 + 2：每块服务端各自分组、各自给数。
  // 取第一块会少报 2 条（验证会话 R1 抓到的阻塞就是这个）。
  const runs = [
    runWith([{ track_id: 1, ok: true, proposals: [] }], { groups: 1, tracks: 10, changed: 4, unmatched: 0 }),
    runWith([{ track_id: 2, ok: true, proposals: [] }], { groups: 1, tracks: 2, changed: 2, unmatched: 0 }),
  ];

  const s = summarizeAlbumShadow(runs);
  assert.deepEqual(s, { groups: 2, tracks: 12, changed: 6, unmatched: 0 });
  assert.equal(s.changed, 6, "4 + 2，不是第一块的 4");
  assert.equal(s.tracks, 12, "两块覆盖的曲目互不重叠，应当相加");
});

test("#15 legacy 档（响应里没有 album_shadow）⇒ 汇总为 null，界面不多说一句话", () => {
  const runs = [
    runWith([
      { track_id: 1, ok: true, proposals: [{ field: "title" }] },
      { track_id: 2, ok: false, proposals: [] },
    ]),
    runWith([{ track_id: 3, ok: true, proposals: [] }]),
  ];

  assert.equal(summarizeAlbumShadow(runs), null);
});

test("#15 只有一部分块带汇总（中途停止 / 老服务端）⇒ 只把带的那几块相加", () => {
  const runs = [
    runWith([{ track_id: 1, ok: true, proposals: [] }], { groups: 1, tracks: 10, changed: 3, unmatched: 1 }),
    runWith([{ track_id: 2, ok: true, proposals: [] }]),
  ];

  assert.deepEqual(summarizeAlbumShadow(runs), { groups: 1, tracks: 10, changed: 3, unmatched: 1 });
});

test("#15 一块都没跑（停止在第一块之前）⇒ 没有汇总，不报「会改变 0 条」", () => {
  assert.equal(summarizeAlbumShadow([]), null);
});

test("#790 AC3：影子汇总透传「现行错误数只能离线算」的说明码", () => {
  // 「现在有多少条是错的」要正确答案做基准，运行期算不出来 ⇒ 服务端在汇总里带
  // 一个稳定说明码，界面据此补一句「要离线 mt-eval shadow 才算得出」。
  const withNote = [
    runWith([{ track_id: 1, ok: true, proposals: [] }], {
      groups: 1,
      tracks: 10,
      changed: 3,
      unmatched: 1,
      note: "current_errors_offline_only",
    }),
  ];
  assert.equal(
    summarizeAlbumShadow(withNote)?.note,
    "current_errors_offline_only",
    "说明码必须透传到界面，否则用户以为报告少了「现行错误数」",
  );

  // 旧服务端 / 中途停止后没有带码的块 ⇒ 界面一个字都不多加。
  const oldServer = [
    runWith([{ track_id: 2, ok: true, proposals: [] }], { groups: 1, tracks: 10, changed: 3, unmatched: 1 }),
  ];
  assert.equal(
    summarizeAlbumShadow(oldServer)?.note,
    undefined,
    "没有说明码时不得凭空补文案",
  );
});