// P2 回归：任务中心里「一个任务只归一类，错误只在真正失败时展示」。
//
// 缺陷现场（只读界面验证 24d）：
//   任务 3 个，顶栏却写「进行中 1 · 已完成 1 · 失败 2」（1+1+2=4 ≠ 3）；
//   任务列表 rows = [2, 1, 3, 2]（任务 2 出现两次）；
//   正在运行的 scrape 任务 2 详情里挂着「进程中断（启动清理）」。
// 根因：后端恢复运行没清 error；前端把 `!!j.error` 也当作失败。
import test, { afterEach } from "node:test";
import assert from "node:assert/strict";
import { register } from "tsx/esm/api";

register();

const { jobBucket, jobCounts } = await import("../src/features/jobs/jobResume.ts");

test("jobBucket 只按 status 归类", () => {
  assert.equal(jobBucket({ status: "running" }), "active");
  assert.equal(jobBucket({ status: "queued" }), "active");
  assert.equal(jobBucket({ status: "paused" }), "active");
  assert.equal(jobBucket({ status: "done" }), "done");
  assert.equal(jobBucket({ status: "cancelled" }), "done");
  assert.equal(jobBucket({ status: "failed" }), "failed");
});

test("jobCounts 不把带残留 error 的运行中任务重复算进失败", () => {
  // 缺陷现场：任务 2 是 running 但残留上一轮启动清理写的 error。
  const jobs = [
    { id: 2, status: "running", error: "进程中断（启动清理）" },
    { id: 1, status: "done", error: null },
    { id: 3, status: "failed", error: "读取失败" },
  ];
  const c = jobCounts(jobs);
  assert.deepEqual(c, { running: 1, done: 1, failed: 1 });
  assert.equal(c.running + c.done + c.failed, jobs.length, "三类之和必须等于任务总数");

  // 每个任务只落一个组，任何任务都不能被数两次。
  const buckets = jobs.map((j) => jobBucket(j));
  assert.equal(buckets.filter((b) => b === "active").length, 1);
  assert.equal(buckets.filter((b) => b === "done").length, 1);
  assert.equal(buckets.filter((b) => b === "failed").length, 1);
});

// ---------------------------------------------------------------------------
// 渲染真实 JobsPage：顶栏数字与列表行必须一致，运行中的任务不展示过期错误
// ---------------------------------------------------------------------------
const { JSDOM } = await import("jsdom");
const dom = new JSDOM("<!doctype html><html><body></body></html>", {
  url: "http://localhost/",
});
globalThis.window = dom.window;
globalThis.document = dom.window.document;
Object.defineProperty(globalThis, "navigator", {
  value: dom.window.navigator,
  configurable: true,
  writable: true,
});
globalThis.localStorage = dom.window.localStorage;
globalThis.HTMLElement = dom.window.HTMLElement;
globalThis.Node = dom.window.Node;
globalThis.Event = dom.window.Event;
globalThis.CustomEvent = dom.window.CustomEvent;
globalThis.MutationObserver = dom.window.MutationObserver;
globalThis.requestAnimationFrame = (cb) => setTimeout(cb, 0);
globalThis.cancelAnimationFrame = (id) => clearTimeout(id);
globalThis.HTMLElement.prototype.scrollIntoView = () => {};
dom.window.matchMedia = (query) => ({
  matches: false,
  media: query,
  onchange: null,
  addEventListener: () => {},
  removeEventListener: () => {},
  addListener: () => {},
  removeListener: () => {},
  dispatchEvent: () => false,
});
globalThis.matchMedia = dom.window.matchMedia;

const { createElement } = await import("react");
const { render, cleanup, act, fireEvent } = await import("@testing-library/react");
const { QueryClient, QueryClientProvider } = await import("@tanstack/react-query");
const { MemoryRouter } = await import("react-router-dom");
const { LibraryProvider } = await import("../src/state/library.tsx");
const { JobsPage } = await import("../src/features/jobs/JobsPage.tsx");

const clients = [];
afterEach(() => {
  cleanup();
  for (const c of clients) {
    c.clear();
    c.unmount();
  }
  clients.length = 0;
});

function makeClient() {
  return new QueryClient({
    defaultOptions: {
      queries: {
        retry: 0,
        gcTime: 0,
        staleTime: 0,
        refetchOnMount: false,
        refetchOnWindowFocus: false,
        refetchOnReconnect: false,
      },
    },
  });
}

/** mock fetch：按 URL 包含关系返回固定 JSON（非 2xx 用 { status, body } 描述）。 */
function mockFetch(routes) {
  globalThis.fetch = async (url) => {
    const u = String(url);
    for (const [prefix, body] of Object.entries(routes)) {
      if (!u.includes(prefix)) continue;
      if (body && typeof body === "object" && "status" in body && "body" in body) {
        const text = typeof body.body === "string" ? body.body : JSON.stringify(body.body);
        return {
          ok: false,
          status: body.status,
          json: async () => JSON.parse(text),
          text: async () => text,
        };
      }
      return {
        ok: true,
        status: 200,
        json: async () => body,
        text: async () => JSON.stringify(body),
      };
    }
    return { ok: true, status: 200, json: async () => ({}), text: async () => "{}" };
  };
}

async function flush() {
  await act(async () => {
    await new Promise((r) => setTimeout(r, 0));
  });
}

async function waitFor(container, predicate, timeoutMs = 2500, label = "条件") {
  const start = Date.now();
  for (;;) {
    const ok = predicate(container);
    if (ok) return ok;
    if (Date.now() - start > timeoutMs) {
      assert.fail(`等待「${label}」超时（${timeoutMs}ms）`);
    }
    await act(async () => {
      await new Promise((r) => setTimeout(r, 10));
    });
  }
}

test("JobsPage 顶栏计数与列表行一致，运行中任务不展示过期错误", async () => {
  const now = Math.floor(Date.now() / 1000);
  mockFetch({
    "/api/libraries": [
      {
        id: 1,
        name: "占位库",
        track_count: 3,
        level: null,
        excludes: [],
        offline: false,
        roots: ["/<LOCAL_WORK>"],
      },
    ],
    "/api/libraries/1/counts": { total: 3, missing: 0, suggested: 0, no_match: 0 },
    "/api/jobs": {
      items: [
        {
          id: 2,
          kind: "scrape",
          status: "running",
          progress: 3,
          total: 10,
          created_at: now,
          error: "进程中断（启动清理）",
          payload: null,
        },
        {
          id: 1,
          kind: "scan",
          status: "done",
          progress: 5,
          total: 5,
          created_at: now - 60,
          error: null,
          payload: JSON.stringify({ report: { audio: 5, added: 5, unchanged: 0, read_failed: 0 } }),
        },
        {
          id: 3,
          kind: "fingerprint",
          status: "failed",
          progress: 0,
          total: 10,
          created_at: now - 120,
          error: "读取失败",
          payload: null,
        },
      ],
    },
    "/healthz?deep=1": { ok: true, status: "ok", stalled: [], workers_age_secs: {} },
    "/api/notifications": { items: [] },
  });
  const client = makeClient();
  clients.push(client);
  const { container } = render(
    createElement(
      QueryClientProvider,
      { client },
      createElement(
        MemoryRouter,
        { initialEntries: ["/jobs"] },
        createElement(LibraryProvider, null, createElement(JobsPage)),
      ),
    ),
  );
  await flush();
  await waitFor(
    container,
    (c) => c.querySelector('[data-testid="jobs-total"]')?.textContent === "3",
    2500,
    "jobs-total = 3",
  );

  const running = container.querySelector('[data-testid="jobs-running"]');
  const done = container.querySelector('[data-testid="jobs-done"]');
  const failed = container.querySelector('[data-testid="jobs-failed"]');
  assert.equal(running?.textContent, "1", "进行中只算 running/queued");
  assert.equal(done?.textContent, "1");
  assert.equal(failed?.textContent, "1", "失败只算 status=failed，残留 error 不算");

  const rows = [...container.querySelectorAll('[data-testid="job-row"]')];
  const ids = rows.map((r) => r.getAttribute("data-job"));
  assert.deepEqual(ids, ["2", "1", "3"], `每个任务只出现一次且只在正确分组：${ids}`);

  // 选中运行中的任务 2，切到「没找到」页签：它带着残留 error，但不能展示失败原因。
  const row2 = rows.find((r) => r.getAttribute("data-job") === "2");
  fireEvent.click(row2);
  await flush();
  const missTab = [...container.querySelectorAll(".vtab")].find((b) =>
    (b.textContent ?? "").includes("没找到"),
  );
  assert.ok(missTab, "应有「没找到」页签");
  fireEvent.click(missTab);
  await flush();
  assert.equal(container.querySelector(".jobs-log"), null, "运行中任务不展示过期错误");
  assert.ok(
    container.textContent.includes("没有失败的项目"),
    "运行中任务的失败页签应是空态",
  );

  // 真正失败的任务 3 仍展示失败原因。
  const row3 = rows.find((r) => r.getAttribute("data-job") === "3");
  fireEvent.click(row3);
  await flush();
  const log = container.querySelector(".jobs-log");
  assert.equal(log?.textContent, "读取失败", "只有真失败的任务展示错误原因");
});
