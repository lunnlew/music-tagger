// 行为测试：风险徽标必须渲染 riskText(risk) 的输出（替换旧 AST 守卫 risk-text.test.mjs）。
//
// testing.md §7 第 2 步：旧守卫用 TypeScript AST 检查「两个组件的徽标把各自条目的 risk
// 交给 riskText(...)」，是 change-detector test（重构误红、代码坏时不红）。这里改成
// React Testing Library 渲染真实组件，断言徽标 DOM 里出现 riskText(risk) 的文本。
// 这是渲染行为，代码坏（比如退回内联 Math.round / String(risk) / 常量）时立即变红。
import test, { afterEach } from "node:test";
import assert from "node:assert/strict";
import { register } from "tsx/esm/api";

// tsx 加载器：让 node --test 能 import .tsx 组件（JSX 不能被 Node 原生 strip-types 处理）。
register();

// jsdom 全局必须在任何 React / DOM 组件 import 之前建立。
// 注意：不要用 pretendToBeVisual —— 它让 jsdom 跑一个连续 rAF 循环，
// node --test 的事件循环因此永不退出（测试跑完也会挂住）。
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
const { QueueBar } = await import("../src/features/library/QueueBar.tsx");
const { ReviewRow } = await import("../src/features/review/ReviewPage.tsx");
const { riskText } = await import("../src/features/review/riskText.ts");
const { reasonLabel } = await import("../src/features/review/reasonLabel.ts");

/** 一个能喂给两个组件的待复核项（risk / reason 由测试传入）。 */
function makeItem(risk, reason) {
  return {
    track_id: 7,
    score: 0.8,
    risk,
    reason,
    current: { title: "某曲目", artist: "某艺术家", album: "某专辑" },
    proposals: [],
  };
}

/**
 * react-query 的查询（useQuery / useInfiniteQuery）会留下 GC / 重试定时器，
 * 不把它们清掉，node --test 的事件循环就永不退出。gcTime/staleTime=0 +
 * 每次测试后 client.unmount() 是清除这些定时器的标准做法。
 */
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

const clients = [];
afterEach(() => {
  cleanup();
  for (const c of clients) {
    c.clear();
    c.unmount();
  }
  clients.length = 0;
});

/** mock fetch：按 URL 路由返回固定 JSON。 */
function mockFetch(routes) {
  globalThis.fetch = async (url) => {
    const u = String(url);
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
}

/** 等待 react-query 的初始异步 fetch 落地，再取 DOM。 */
async function flush() {
  await act(async () => {
    await new Promise((r) => setTimeout(r, 0));
  });
}

/**
 * 轮询等待某个 testid 的元素出现（react-query 的异步 fetch 可能需要多个
 * microtask/tick 才落地；一次性 setTimeout(0) 会偶发过早返回，造成 flaky）。
 * 带超时，避免等待卡死。
 */
async function waitForTestId(container, testId, timeoutMs = 2000) {
  const start = Date.now();
  for (;;) {
    const el = container.querySelector(`[data-testid="${testId}"]`);
    if (el) return el;
    if (Date.now() - start > timeoutMs) {
      assert.fail(`等不到 data-testid="${testId}"（${timeoutMs}ms 超时）`);
    }
    await act(async () => {
      await new Promise((r) => setTimeout(r, 10));
    });
  }
}

test("QueueBar 队列条徽标渲染 riskText(risk) 的文本", async () => {
  const risk = 0.42;
  mockFetch({
    "/api/scrape/proposals": {
      items: [makeItem(risk, null)],
      total: 1,
      limit: 100,
      offset: 0,
      has_more: false,
    },
    "/api/me": { ok: true, read_only: false, data_dir: "/tmp" },
  });
  const client = makeClient();
  clients.push(client);
  const { container } = render(
    createElement(QueryClientProvider, { client },
      createElement(QueueBar),
    ),
  );
  await flush();
  const badge = await waitForTestId(container, "queue-risk-value");
  assert.ok(
    badge.textContent.includes(riskText(risk)),
    `队列条徽标应包含 riskText(${risk})=${riskText(risk)}，实际渲染：${badge.textContent}`,
  );
});

test("QueueBar 队列条跳过原因徽标渲染 reasonLabel(reason) 的文本", async () => {
  const reason = "policy:field_low_confidence:0.62<0.90";
  mockFetch({
    "/api/scrape/proposals": {
      items: [makeItem(0.42, reason)],
      total: 1,
      limit: 100,
      offset: 0,
      has_more: false,
    },
    "/api/me": { ok: true, read_only: false, data_dir: "/tmp" },
  });
  const client = makeClient();
  clients.push(client);
  const { container } = render(
    createElement(QueryClientProvider, { client },
      createElement(QueueBar),
    ),
  );
  await flush();
  const badge = await waitForTestId(container, "review-queue-skip-reason");
  const label = reasonLabel(reason, (k) => k);
  assert.ok(
    badge.textContent.includes(label),
    `队列条原因徽标应包含 reasonLabel(${reason})=${label}，实际渲染：${badge.textContent}`,
  );
  // 内部门控码不得直接铺给用户（#727 R3）。
  assert.ok(!badge.textContent.includes(reason), "内部门控码不得直接渲染给用户");
});

test("ReviewRow 复核页行徽标渲染 riskText(risk) 的文本", async () => {
  const risk = 0.42;
  mockFetch({
    "/api/tracks/7": {
      track: {
        id: 7,
        library_id: 1,
        rel_path: "dir/某曲目.flac",
        title: "某曲目",
        artist: "某艺术家",
        album: "某专辑",
        track_no: 1,
        disc_no: 1,
        year: 2024,
        genre: null,
        composer: null,
        lyricist: null,
        comment: null,
        duration_sec: 200,
        file_size: 1000,
        status: "done",
      },
      tags: null,
      versions: 0,
    },
  });
  const client = makeClient();
  clients.push(client);
  const props = {
    item: makeItem(risk, null),
    selected: false,
    checked: false,
    resolved: false,
    canAccept: true,
    onOpen: () => {},
    onToggle: () => {},
    onAccept: () => {},
    onSkip: () => {},
    onRestore: () => {},
    busy: false,
  };
  const { container } = render(
    createElement(QueryClientProvider, { client },
      createElement(ReviewRow, props),
    ),
  );
  await flush();
  const badge = await waitForTestId(container, "rv-risk-value");
  assert.ok(
    badge.textContent.includes(riskText(risk)),
    `复核行徽标应包含 riskText(${risk})=${riskText(risk)}，实际渲染：${badge.textContent}`,
  );
});

test("ReviewRow 复核页行跳过原因徽标渲染 reasonLabel(reason) 的文本", async () => {
  const reason = "policy:low_trust";
  mockFetch({
    "/api/tracks/7": {
      track: {
        id: 7,
        library_id: 1,
        rel_path: "dir/某曲目.flac",
        title: "某曲目",
        artist: "某艺术家",
        album: "某专辑",
        track_no: 1,
        disc_no: 1,
        year: 2024,
        genre: null,
        composer: null,
        lyricist: null,
        comment: null,
        duration_sec: 200,
        file_size: 1000,
        status: "done",
      },
      tags: null,
      versions: 0,
    },
  });
  const client = makeClient();
  clients.push(client);
  const props = {
    item: makeItem(0.42, reason),
    selected: false,
    checked: false,
    resolved: false,
    canAccept: true,
    onOpen: () => {},
    onToggle: () => {},
    onAccept: () => {},
    onSkip: () => {},
    onRestore: () => {},
    busy: false,
  };
  const { container } = render(
    createElement(QueryClientProvider, { client },
      createElement(ReviewRow, props),
    ),
  );
  await flush();
  const badge = await waitForTestId(container, "rv-skip-reason");
  const label = reasonLabel(reason, (k) => k);
  assert.ok(
    badge.textContent.includes(label),
    `复核行原因徽标应包含 reasonLabel(${reason})=${label}，实际渲染：${badge.textContent}`,
  );
});

test("riskText 仍是唯一的渲染口径（纯函数单元断言）", () => {
  // 旧守卫里 riskText 自身的三个用例也在这里（迁移订单：保留纯函数行为，删 AST）。
  const cases = [
    [0, "0"],
    [0.07, "7"],
    [0.42, "42"],
    [1, "100"],
  ];
  for (const [risk, expected] of cases) {
    assert.equal(riskText(risk), expected, `risk=${risk} 应渲染为 ${expected}`);
  }
  assert.equal(
    new Set(cases.map(([risk]) => riskText(risk))).size,
    cases.length,
    "0 / 7 / 42 / 100 必须是四种不同文本",
  );
});

test("riskText 保持既有 Math.round 半上取整", () => {
  assert.equal(riskText(0.005), "1", "0.5 上取整到 1");
  assert.equal(riskText(0.004), "0", "0.4 下取整到 0");
});

test("riskText 保持非有限输入的既有渲染", () => {
  assert.equal(riskText(NaN), "NaN");
  assert.equal(riskText(Infinity), "Infinity");
  assert.equal(riskText(-Infinity), "-Infinity");
});
