// 迭代 15 界面缺陷回归（P1 预演等待态 / P3 首次使用空态 / P4 未知路由 404 / P5 匹配页错误呈现）。
//
// 全部渲染真实页面组件（React Testing Library + jsdom），用 mock fetch 喂数据：
//   - P1：`/api/organize/plan` 未返回时统计条是「—」+「正在预演…」，不显示 0 和「没有冲突」；
//   - P3：没有任何音乐库时 `/library` 显示 `library-empty`（no-library）与添加入口；
//   - P4：未知路径渲染 404 页（外壳内），带「返回曲库 / 回到首页」入口；
//   - P5：匹配页失败时只显示可读的后端 message（或 HTTP 状态），不铺原始响应体。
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
const { render, cleanup, act } = await import("@testing-library/react");
const { QueryClient, QueryClientProvider } = await import("@tanstack/react-query");
const { MemoryRouter } = await import("react-router-dom");
const { LibraryProvider } = await import("../src/state/library.tsx");
const { LibraryPage } = await import("../src/features/library/LibraryPage.tsx");
const { OrganizePage } = await import("../src/features/organize/OrganizePage.tsx");
const { MatchPage } = await import("../src/features/match/MatchPage.tsx");
const { App } = await import("../src/App.tsx");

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

const LIB = {
  id: 1,
  name: "占位库",
  track_count: 3,
  level: null,
  excludes: [],
  offline: false,
  roots: ["/<LOCAL_WORK>"],
};

/** 固定 JSON 响应。`{ status, body }` 表示非 2xx（body 可为字符串或 JSON 值）。 */
function jsonResponse(body, status = 200) {
  const text = typeof body === "string" ? body : JSON.stringify(body);
  return {
    ok: status >= 200 && status < 300,
    status,
    json: async () => JSON.parse(text),
    text: async () => text,
  };
}

/** 按 URL 包含关系路由的 mock fetch；handler 可以是函数，返回响应或 Promise。 */
function mockFetch(routes) {
  globalThis.fetch = async (url) => {
    const u = String(url);
    for (const [prefix, h] of Object.entries(routes)) {
      if (!u.includes(prefix)) continue;
      const hit = typeof h === "function" ? await h(u) : h;
      if (hit && typeof hit === "object" && "status" in hit && "body" in hit) {
        return jsonResponse(hit.body, hit.status);
      }
      if (hit && typeof hit === "object" && typeof hit.json === "function") return hit;
      return jsonResponse(hit);
    }
    return jsonResponse({});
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

function waitForTestId(container, testId) {
  return waitFor(
    container,
    (c) => c.querySelector(`[data-testid="${testId}"]`),
    2500,
    `data-testid="${testId}"`,
  );
}

function renderAt(path, element) {
  const client = makeClient();
  clients.push(client);
  return render(
    createElement(
      QueryClientProvider,
      { client },
      createElement(
        MemoryRouter,
        { initialEntries: [path] },
        createElement(LibraryProvider, null, element),
      ),
    ),
  );
}

// ---------------------------------------------------------------------------
// P3：首次使用 / 没有音乐库 → 空态 + 明确入口
// ---------------------------------------------------------------------------
test("LibraryPage 没有音乐库时显示空态与添加/导入入口，而不是一排 —/0", async () => {
  mockFetch({
    "/api/libraries": [],
    "/api/me": { ok: true, read_only: true, data_dir: "/<LOCAL_WORK>" },
    "/api/notifications": { items: [] },
  });
  const { container } = renderAt("/library", createElement(LibraryPage));
  const empty = await waitForTestId(container, "library-empty");
  assert.equal(empty.getAttribute("data-empty-kind"), "no-library");
  assert.ok(empty.textContent.includes("还没有音乐库"), `空态要说明还没有音乐库：${empty.textContent}`);

  const onboarding = container.querySelector('[data-testid="library-empty-onboarding"]');
  assert.ok(onboarding, "空态必须有添加音乐库入口");
  assert.equal(onboarding.getAttribute("href"), "/onboarding");
  assert.ok(
    /添加音乐库|首次使用|开始/.test(onboarding.textContent ?? ""),
    `入口文案要能引导新用户：${onboarding.textContent}`,
  );
  const imp = container.querySelector('[data-testid="library-empty-import"]');
  assert.equal(imp?.getAttribute("href"), "/import");
  assert.equal(
    container.querySelector('[data-testid="library-empty-settings"]')?.getAttribute("href"),
    "/settings-library",
  );
  assert.equal(
    container.querySelector('[data-testid="library-total"]'),
    null,
    "无库时不应渲染曲目表的 0 统计",
  );
});

// ---------------------------------------------------------------------------
// P4：未知路由不再白屏 → 外壳内 404 页 + 返回入口
// ---------------------------------------------------------------------------
test("未知路径渲染 404 页并带返回曲库 / 回到首页入口", async () => {
  mockFetch({
    "/api/me": { ok: true, read_only: true, data_dir: "/<LOCAL_WORK>" },
    "/api/libraries": [],
    "/api/notifications": { items: [] },
  });
  const { container } = renderAt("/no-such-route", createElement(App));
  const nf = await waitForTestId(container, "not-found");
  assert.ok(container.querySelector('[data-testid="app-shell"]'), "404 页要在应用外壳内");
  assert.ok(nf.textContent.includes("页面不存在"), `404 页有明确提示：${nf.textContent}`);
  const lib = container.querySelector('[data-testid="not-found-library"]');
  const home = container.querySelector('[data-testid="not-found-home"]');
  assert.equal(lib?.getAttribute("href"), "/library");
  assert.equal(home?.getAttribute("href"), "/");
  assert.ok(lib?.textContent.includes("返回曲库"));
  assert.ok(home?.textContent.includes("回到首页"));
});

// ---------------------------------------------------------------------------
// P1：整理预演等待中显示「计算中」，不显示 0 统计 / 「没有冲突」
// ---------------------------------------------------------------------------
test("OrganizePage 预演等待时显示计算中而非 0 统计，返回后切回正常统计", async () => {
  let releasePlan;
  const planPromise = new Promise((resolve) => {
    releasePlan = resolve;
  });
  mockFetch({
    "/api/libraries": [LIB],
    "/api/libraries/1/counts": { total: 3, missing: 0, suggested: 0, no_match: 0 },
    "/api/notifications": { items: [] },
    "/api/organize/plan": () => planPromise,
  });
  const { container } = renderAt("/organize", createElement(OrganizePage));
  await waitFor(
    container,
    (c) => (c.querySelector('[data-testid="org-msg"]')?.textContent ?? "").includes("正在预演"),
    2500,
    "org-msg 显示正在预演",
  );
  assert.equal(container.querySelector('[data-testid="org-move-count"]')?.textContent, "—");
  assert.equal(container.querySelector('[data-testid="org-conflict-count"]')?.textContent, "—");
  assert.equal(container.querySelector('[data-testid="org-total"]')?.textContent, "—");
  assert.ok(container.querySelector('[data-testid="organize-pending"]'), "等待时应显示计算中占位");
  assert.ok(
    !container.textContent.includes("没有发现同名文件冲突"),
    "等待时不能说「没有发现冲突」",
  );

  await act(async () => {
    releasePlan(jsonResponse({ rows: [], ok: 0, reversible: false }));
    await new Promise((r) => setTimeout(r, 20));
  });
  await waitFor(
    container,
    (c) => (c.querySelector('[data-testid="org-msg"]')?.textContent ?? "").includes("预览已生成"),
    2500,
    "org-msg 显示预览已生成",
  );
  assert.equal(container.querySelector('[data-testid="org-total"]')?.textContent, "0");
  assert.equal(container.querySelector('[data-testid="organize-pending"]'), null);
});

// ---------------------------------------------------------------------------
// P5：匹配页失败只显示可读原因，不打印原始响应体
// ---------------------------------------------------------------------------
const TRACK_DETAIL = {
  track: {
    id: 5,
    library_id: 1,
    rel_path: "dir/占位曲名.flac",
    title: "占位曲名",
    artist: "占位歌手",
    album: null,
    track_no: 1,
    disc_no: 1,
    year: null,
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
};

test("MatchPage 展示后端 message，不显示原始 JSON 错误体", async () => {
  mockFetch({
    "/api/libraries": [LIB],
    "/api/libraries/1/counts": { total: 3, missing: 0, suggested: 0, no_match: 0 },
    "/api/notifications": { items: [] },
    "/api/tracks/5": TRACK_DETAIL,
    "/api/tracks?": { items: [], total: 0 },
    "/api/match": { status: 404, body: { code: 2, message: "曲目不存在" } },
  });
  const { container } = renderAt("/match?track=5", createElement(MatchPage));
  await waitFor(
    container,
    (c) => c.textContent.includes("查询失败"),
    2500,
    "匹配页显示查询失败",
  );
  const text = container.textContent;
  assert.ok(text.includes("查询失败：曲目不存在"), `应显示可读的后端原因：${text.slice(0, 300)}`);
  assert.ok(!text.includes('{"code"'), "不得把原始 JSON 错误体铺到界面上");
  assert.ok(!text.includes("HTTP 404"), "有后端 message 时不再只报 HTTP 状态");
});

test("MatchPage 对非 JSON 的上游错误体只显示 HTTP 状态，不打印原始内容", async () => {
  mockFetch({
    "/api/libraries": [LIB],
    "/api/libraries/1/counts": { total: 3, missing: 0, suggested: 0, no_match: 0 },
    "/api/notifications": { items: [] },
    "/api/tracks/5": TRACK_DETAIL,
    "/api/tracks?": { items: [], total: 0 },
    "/api/match": { status: 502, body: "<html>raw upstream body</html>" },
  });
  const { container } = renderAt("/match?track=5", createElement(MatchPage));
  await waitFor(
    container,
    (c) => c.textContent.includes("查询失败"),
    2500,
    "匹配页显示查询失败",
  );
  const text = container.textContent;
  assert.ok(text.includes("查询失败：HTTP 502"), `无 message 时回退 HTTP 状态：${text.slice(0, 300)}`);
  assert.ok(!text.includes("raw upstream body"), "不得显示原始响应体内容");
});
