/**
 * #216 缺口 1/2：复核页键盘流（[OL-13:keyboard-flow]）与移动端动作栏（[OL-30]）。
 *
 * 键盘流的 oracle 是**页面发出的写请求**，不是「队列少了一条」：
 * accept 走 POST /api/patches + /api/scrape/mark-accepted，dismiss 走 /api/scrape/dismiss，
 * 两者都会让 pending 减一，所以数条数分不出「按 A 却跳过」。这里拦请求、记 track_id。
 *
 * 队列数据打桩（本机没有外部源，真实 proposals 要靠 MB 源才会生成），
 * 因此这条用例只验页面接线，不依赖刮削流水线。
 */
import { test, expect } from "../fixtures";
import { tid } from "../helpers/selectors";

type Proposed = {
  track_id: number;
  score: number | null;
  margin: number | null;
  ambiguous: boolean;
  top_score: number | null;
  second_score: number | null;
  risk: number;
  priority: string;
  album_key: string | null;
  reason: string | null;
  current: { title: string; artist: string; album: string };
  proposals: { field: string; from: string | null; to: string; source?: string; script_only?: boolean }[];
};

/** 三条待复核建议：A/R/S 各自能落到**不同**的 track_id 上，便于分辨「按了哪个键」 */
const proposal = (trackId: number, from: string, to: string): Proposed => ({
  track_id: trackId,
  score: 50,
  margin: 5,
  ambiguous: false,
  top_score: 55,
  second_score: 50,
  risk: 30,
  priority: "P2",
  album_key: null,
  reason: null,
  current: { title: from, artist: "E2E Artist", album: "E2E Album" },
  proposals: [{ field: "title", from, to, source: "MusicBrainz", script_only: false }],
});

type Call = { kind: "accept" | "dismiss" | "patch"; trackId: number | null };

const trackOf = (body: string | null): number | null =>
  (JSON.parse(body ?? "{}") as { track_id?: number }).track_id ?? null;

/** 拦下复核页的写请求，记录「谁被调用 + 针对哪一条」；不写真实库。 */
async function stubReviewApi(page: import("playwright").Page, calls: Call[]) {
  await page.route("**/api/scrape/proposals*", (route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({
        items: [
          proposal(901, "Old One", "New One"),
          proposal(902, "Old Two", "New Two"),
          proposal(903, "Old Three", "New Three"),
        ],
        total: 3,
        limit: 500,
        offset: 0,
        has_more: false,
      }),
    }),
  );
  await page.route("**/api/patches", (route) => {
    const trackId = trackOf(route.request().postData());
    calls.push({ kind: "patch", trackId });
    return route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ track_id: trackId, outcome: "written", version_id: 1, fields: 1, skipped: [] }),
    });
  });
  await page.route("**/api/scrape/mark-accepted", (route) => {
    const trackId = trackOf(route.request().postData());
    calls.push({ kind: "accept", trackId });
    return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ ok: true }) });
  });
  await page.route("**/api/scrape/dismiss", (route) => {
    const trackId = trackOf(route.request().postData());
    calls.push({ kind: "dismiss", trackId });
    return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ ok: true }) });
  });
}

test("[OL-13:keyboard-flow] J/K 移动选中、A 接受、R 拒绝、S 跳过各落到不同条目", async ({ page }) => {
  const calls: Call[] = [];
  await stubReviewApi(page, calls);

  await page.goto("/review");
  await expect(tid(page, "review-row-901")).toBeVisible();
  // 进页面时没有选中项（抽屉不渲染）——先断言这一点，否则「按 J 打开抽屉」可能是虚绿
  await expect(tid(page, "review-drawer"), "初始不应有选中项").toHaveCount(0);

  // J：选中第一条并打开抽屉；只移动，不写
  await page.keyboard.press("j");
  await expect(tid(page, "review-drawer"), "J 应选中第一条").toBeVisible();
  await expect(tid(page, "review-drawer")).toContainText("New One");
  expect(calls, "移动不应产生写请求").toEqual([]);

  // K：已在第一条，停住不绕回；随后的 A 仍应作用于 901（若 K 把选中挪走就会是别的 id）
  await page.keyboard.press("k");
  await page.keyboard.press("a");
  await expect.poll(() => calls.filter((c) => c.kind === "accept").map((c) => c.trackId), {
    message: "K 之后按 A 应接受第一条",
  }).toEqual([901]);
  expect(calls.filter((c) => c.kind === "patch").map((c) => c.trackId), "接受应走写入补丁").toEqual([901]);
  expect(calls.filter((c) => c.kind === "dismiss"), "A 不得调用 dismiss").toEqual([]);

  // 接受后选中项前移到 902：R 只发 dismiss，且不写补丁
  await page.keyboard.press("r");
  await expect.poll(() => calls.filter((c) => c.kind === "dismiss").map((c) => c.trackId), {
    message: "R 应拒绝当前条",
  }).toEqual([902]);

  // 再前移到 903：S 也只发 dismiss
  await page.keyboard.press("s");
  await expect.poll(() => calls.filter((c) => c.kind === "dismiss").map((c) => c.trackId), {
    message: "S 应跳过当前条",
  }).toEqual([902, 903]);
  expect(calls.filter((c) => c.kind === "accept").map((c) => c.trackId), "S/R 不得走接受").toEqual([901]);
  expect(calls.filter((c) => c.kind === "patch").map((c) => c.trackId), "S/R 不得写补丁").toEqual([901]);
});

test("[OL-30:mobile-action-bar] 复核页动作栏 390 可见、1280 隐藏，底栏接受走同一条写路径", async ({ page }) => {
  const calls: Call[] = [];
  await stubReviewApi(page, calls);

  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto("/review");
  await expect(tid(page, "app-shell")).toBeVisible();
  await expect(tid(page, "mobile-action-bar"), "≤900px 应渲染固定动作栏").toBeVisible();
  await expect(tid(page, "mbar-accept"), "动作栏要能接受当前一条").toBeVisible();

  await page.keyboard.press("j");
  await tid(page, "mbar-accept").click();
  await expect.poll(() => calls.filter((c) => c.kind === "accept").map((c) => c.trackId), {
    message: "底栏接受应走 accept",
  }).toEqual([901]);
  expect(calls.filter((c) => c.kind === "dismiss"), "底栏接受不得调用 dismiss").toEqual([]);

  await page.setViewportSize({ width: 1280, height: 800 });
  await expect(tid(page, "mobile-action-bar"), "桌面档应隐藏动作栏").toBeHidden();
});

test("[OL-30:mobile-action-bar] 任务页与整理页 390 档也有动作栏", async ({ page }) => {
  // 任务页的底栏跟随「当前聚焦任务」，没有任务时不渲染
  await page.route("**/api/jobs", (route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({
        items: [
          {
            id: 4242,
            kind: "scan",
            status: "running",
            progress: 0,
            total: 10,
            error: null,
            created_at: 1700000000,
            payload: null,
            message: null,
          },
        ],
      }),
    }),
  );

  await page.setViewportSize({ width: 390, height: 844 });

  await page.goto("/jobs");
  // 任务页的底栏跟随「选中任务」：先点开一条任务行
  await tid(page, "job-row").first().click();
  await expect(tid(page, "mobile-action-bar"), "任务页 ≤900px 应有固定动作栏").toBeVisible();
  await expect(tid(page, "mbar-job-cancel"), "任务页动作栏应能取消当前任务").toBeVisible();

  await page.goto("/organize");
  await expect(tid(page, "mobile-action-bar"), "整理页 ≤900px 应有固定动作栏").toBeVisible();
  await expect(tid(page, "mbar-org-apply"), "整理页动作栏应能执行移动").toBeVisible();
});
