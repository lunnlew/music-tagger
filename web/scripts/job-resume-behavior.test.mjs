// 行为测试：任务抽屉对可恢复作业（cancelled scrape / paused）渲染「继续」按钮，
// 点击后调用 resume API（替换旧 AST 守卫 job-resume-guard.test.mjs）。
//
// testing.md §7 第 4 步：旧守卫用 TypeScript AST 检查「任务中心 / 抽屉的按钮条件
// 调用 canResumeJob、resume 动作接上」与进度条真值表，是 change-detector test。
// 这里的真实行为由两层覆盖：
//   1) 后端 mt-server/src/jobs.rs 的 medium 集成测试 pause_stops_progress_and_resume_continues
//      （起作业 → 暂停 → 断言进度停 → 恢复 → 断言继续），已存在。
//   2) 本文件：渲染真实 JobDrawer，断言 cancelled scrape 作业出现「继续」按钮、
//      点击后确实 POST /api/jobs/:id/resume。
// 纯函数口径 canResumeJob / shouldShowJobProgress 也在这里用真值表锁住。
import test, { afterEach } from "node:test";
import assert from "node:assert/strict";
import { register } from "tsx/esm/api";

register();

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

const { createElement } = await import("react");
const { render, cleanup, act } = await import("@testing-library/react");
const { QueryClient, QueryClientProvider } = await import("@tanstack/react-query");
const { JobDrawer } = await import("../src/features/library/JobDrawer.tsx");
const { canResumeJob, shouldShowJobProgress } = await import("../src/features/jobs/jobResume.ts");
const { EN } = await import("../src/i18n/dict.en.ts");
const { ZH_HANT } = await import("../src/i18n/dict.zh-hant.ts");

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

/** 记录 fetch 调用，按 URL 路由返回固定 JSON。 */
function mockFetch(routes) {
  const calls = [];
  globalThis.fetch = async (url, init) => {
    const u = String(url);
    calls.push({ url: u, init });
    for (const [prefix, body] of Object.entries(routes)) {
      if (u.includes(prefix)) {
        return {
          ok: true,
          status: 200,
          json: async () => body,
          text: async () => JSON.stringify(body),
        };
      }
    }
    return { ok: true, status: 200, json: async () => ({}), text: async () => "{}" };
  };
  return calls;
}

async function flush() {
  await act(async () => {
    await new Promise((r) => setTimeout(r, 0));
  });
}

const cancelledScrape = {
  id: 7,
  kind: "scrape",
  status: "cancelled",
  progress: 40,
  total: 100,
  error: null,
  created_at: 1000,
};
const pausedScan = {
  id: 8,
  kind: "scan",
  status: "paused",
  progress: 10,
  total: 50,
  error: null,
  created_at: 1000,
};
const doneScrape = {
  id: 9,
  kind: "scrape",
  status: "done",
  progress: 100,
  total: 100,
  error: null,
  created_at: 1000,
};

test("JobDrawer：cancelled scrape 显示「继续」按钮，点击后调用 resume API", async () => {
  const calls = mockFetch({
    "/api/jobs": { items: [cancelledScrape, doneScrape] },
    "/api/pipeline/state": { manual: false, stage: "scrape" },
    "/api/pipeline/scope": { prefix: "" },
  });
  const client = makeClient();
  clients.push(client);
  const { container } = render(
    createElement(QueryClientProvider, { client },
      createElement(JobDrawer),
    ),
  );
  await flush();
  // 打开抽屉面板。
  const pill = container.querySelector(".job-pill");
  assert.ok(pill, "应有抽屉开关");
  await act(async () => {
    pill.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
  });
  await flush();
  const resume = container.querySelector('[data-testid="job-drawer-resume"]');
  assert.ok(resume, "cancelled scrape 应显示「继续」按钮");
  await act(async () => {
    resume.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
  });
  await flush();
  const resumeCall = calls.find((c) => c.url.includes("/api/jobs/7/resume"));
  assert.ok(resumeCall, "点击「继续」应调用 POST /api/jobs/7/resume");
  assert.equal(resumeCall.init?.method, "POST");
});

test("JobDrawer：done 作业不显示「继续」按钮", async () => {
  const calls = mockFetch({
    "/api/jobs": { items: [doneScrape] },
    "/api/pipeline/state": { manual: false, stage: "scrape" },
    "/api/pipeline/scope": { prefix: "" },
  });
  const client = makeClient();
  clients.push(client);
  const { container } = render(
    createElement(QueryClientProvider, { client },
      createElement(JobDrawer),
    ),
  );
  await flush();
  const pill = container.querySelector(".job-pill");
  await act(async () => {
    pill.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
  });
  await flush();
  assert.equal(
    container.querySelector('[data-testid="job-drawer-resume"]'),
    null,
    "done 作业不应显示「继续」按钮",
  );
});

test("canResumeJob 真值表：paused 任意任务 + cancelled scrape 可恢复，其它不可", () => {
  assert.equal(canResumeJob({ status: "paused", kind: "scrape" }), true);
  assert.equal(canResumeJob({ status: "paused", kind: "scan" }), true);
  assert.equal(canResumeJob({ status: "cancelled", kind: "scrape" }), true);
  assert.equal(canResumeJob({ status: "cancelled", kind: "scan" }), false);
  assert.equal(canResumeJob({ status: "cancelled", kind: "import" }), false);
  assert.equal(canResumeJob({ status: "running", kind: "scrape" }), false);
  assert.equal(canResumeJob({ status: "done", kind: "scrape" }), false);
  assert.equal(canResumeJob({ status: "failed", kind: "scrape" }), false);
});

test("shouldShowJobProgress 真值表：running/queued/paused/cancelled-scrape 显示进度条", () => {
  assert.equal(shouldShowJobProgress({ status: "running", kind: "scrape" }), true);
  assert.equal(shouldShowJobProgress({ status: "queued", kind: "scrape" }), true);
  assert.equal(shouldShowJobProgress({ status: "paused", kind: "scrape" }), true);
  assert.equal(shouldShowJobProgress({ status: "cancelled", kind: "scrape" }), true);
  assert.equal(shouldShowJobProgress({ status: "cancelled", kind: "scan" }), false);
  assert.equal(shouldShowJobProgress({ status: "done", kind: "scrape" }), false);
  assert.equal(shouldShowJobProgress({ status: "failed", kind: "scrape" }), false);
});

test("恢复按钮 i18n：英文是 Resume（不是 Revert），繁体也覆盖「继续」", () => {
  assert.equal(EN["继续"], "Resume", "英文「继续」必须译成 Resume，不得是 Revert（恢复=Revert）");
  assert.equal(ZH_HANT["继续"], "繼續", "繁体必须覆盖「继续」，不能回落简体原文");
});
