/**
 * #216 缺口 1/2：复核页键盘流（[OL-13:keyboard-flow]）与移动端动作栏（[OL-30]）。
 *
 * 这两条以前在 operation-lines.mjs 里是 annotation-only（产品缺口），
 * 现在源码补了 J/K/A/R/S 与 `.mbar`，这里改成硬断言。
 *
 * 键盘流的 oracle 是**页面发出的写请求**，不是「队列少了一条」：
 * accept 走 POST /api/patches + /api/scrape/mark-accepted，dismiss 走 /api/scrape/dismiss，
 * 两者都会让 pending 减一，所以数条数分不出「按 A 却跳过」。这里直接拦截并记录请求，
 * 断言按 A 只出现接受类请求、按 S 只出现 dismiss——把 accept / dismiss 接反会立刻红。
 *
 * 队列数据用 page.route 打桩：本机没有外部源，`/api/scrape/proposals` 的真实数据要靠 MB 源
 * 才会生成，打桩后这条用例只验页面接线，不依赖刮削流水线。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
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

/** 两条待复核建议：只改 title，try 与接受/跳过都有可辨识的写入路径 */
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

/** 拦下复核页的写请求，记录「谁被调用 + 针对哪一条」；不写真实库。 */
async function stubReviewApi(page: import("playwright").Page, calls: Call[]) {
  await page.route("**/api/scrape/proposals*", (route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({
        items: [proposal(901, "Old One", "New One"), proposal(902, "Old Two", "New Two")],
        total: 2,
        limit: 500,
        offset: 0,
        has_more: false,
      }),
    }),
  );
  await page.route("**/api/patches", (route) => {
    const body = JSON.parse(route.request().postData() ?? "{}") as { track_id?: number };
    calls.push({ kind: "patch", trackId: body.track_id ?? null });
    return route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ track_id: body.track_id, outcome: "written", version_id: 1, fields: 1, skipped: [] }),
    });
  });
  await page.route("**/api/scrape/mark-accepted", (route) => {
    const body = JSON.parse(route.request().postData() ?? "{}") as { track_id?: number };
    calls.push({ kind: "accept", trackId: body.track_id ?? null });
    return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ ok: true }) });
  });
  await page.route("**/api/scrape/dismiss", (route) => {
    const body = JSON.parse(route.request().postData() ?? "{}") as { track_id?: number };
    calls.push({ kind: "dismiss", trackId: body.track_id ?? null });
    return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ ok: true }) });
  });
}

test("[OL-13:keyboard-flow] J 打开抽屉、A 只发接受请求、S 只发 dismiss 请求", async ({ page }) => {
  const calls: Call[] = [];
  await stubReviewApi(page, calls);

  await page.goto("/review");
  await expect(tid(page, "review-row-901")).toBeVisible();
  await expect(tid(page, "review-row-902")).toBeVisible();
  // 焦点留在页面主体：window keydown 才收得到（输入框里让位是另一条已单测的规则）
  await page.locator("body").click();

  // J：移动选中并打开抽屉，且不产生任何写请求
  // （打开页面时首条可能已被选中，所以这里只断言「有选中项」而不是断言具体是哪一条）
  await page.keyboard.press("j");
  await expect(tid(page, "review-drawer"), "J 应移动选中并打开抽屉").toBeVisible();
  expect(calls, "移动不应产生写请求").toEqual([]);

  // A：只发接受类请求（patches + mark-accepted），不得发 dismiss
  await page.keyboard.press("a");
  await expect.poll(() => calls.filter((c) => c.kind === "accept").length, { message: "A 应标记接受" }).toBe(1);
  const accepted = calls.find((c) => c.kind === "accept")!.trackId;
  expect([901, 902], "接受应对当前选中条").toContain(accepted);
  expect(calls.filter((c) => c.kind === "patch").map((c) => c.trackId), "A 应对这一条走写入补丁").toEqual([accepted]);
  expect(calls.filter((c) => c.kind === "dismiss"), "A 不得调用 dismiss").toEqual([]);

  // S：先按 J 选中下一条（接受最后一条时选中项会清空），再跳过——只发 dismiss，不再走接受
  await page.keyboard.press("j");
  await page.keyboard.press("s");
  await expect.poll(() => calls.filter((c) => c.kind === "dismiss").length, { message: "S 应跳过当前一条" }).toBe(1);
  const dismissed = calls.find((c) => c.kind === "dismiss")!.trackId;
  expect(dismissed, "S 应作用于与接受不同的另一条").not.toBe(accepted);
  expect(calls.filter((c) => c.kind === "accept").length, "S 之后不得再有接受").toBe(1);
});

test("[OL-30:mobile-action-bar] 复核页动作栏 390 可见、1280 隐藏", async ({ page }) => {
  const calls: Call[] = [];
  await stubReviewApi(page, calls);

  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto("/review");
  await expect(tid(page, "app-shell")).toBeVisible();
  await expect(tid(page, "mobile-action-bar"), "≤900px 应渲染固定动作栏").toBeVisible();
  await expect(tid(page, "mbar-accept"), "动作栏要能接受当前一条").toBeVisible();

  // 底栏按钮与键盘走同一条写路径：点「接受」应发出接受类请求
  await page.keyboard.press("j");
  await tid(page, "mbar-accept").click();
  await expect.poll(() => calls.filter((c) => c.kind === "accept").length, { message: "底栏接受应走 accept" }).toBe(1);
  expect(calls.filter((c) => c.kind === "dismiss"), "底栏接受不得调用 dismiss").toEqual([]);

  await page.setViewportSize({ width: 1280, height: 800 });
  await expect(tid(page, "mobile-action-bar"), "桌面档应隐藏动作栏").toBeHidden();
});

// MUSIC_DIR 由 fixtures 提供给需要真实库的用例；本文件全部打桩，保留导入是为了
// 与其它 review spec 保持同一套环境约定（BASE + MT_TEST_MUSIC_DIR）。
void MUSIC_DIR;
