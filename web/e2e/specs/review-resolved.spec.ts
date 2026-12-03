/**
 * #493：「已处理」页签读后端真实记录，刷新后仍然可见。
 *
 * oracle 是**页面发出的请求 + 刷新后的渲染结果**：以前这个列表只活在浏览器内存里，
 * 刷新一次就空；现在它必须来自 GET /api/scrape/resolved。
 * 队列与已处理都用 page.route 打桩，不依赖本机有没有跑过真实刮削。
 */
import { test, expect } from "../fixtures";
import { tid, expectShell } from "../helpers/selectors";

type Current = { title: string; artist: string; album: string };
type Proposal = { field: string; from: string | null; to: string; source?: string; script_only?: boolean };

const current = (title: string): Current => ({ title, artist: "E2E Artist", album: "E2E Album" });
const proposals = (to: string): Proposal[] => [
  { field: "title", from: null, to, source: "MusicBrainz", script_only: false },
];

/** 一条待复核建议（队列里剩的这一条，用来确认页面正常渲染）。 */
const pendingItem = {
  track_id: 901,
  score: 62,
  margin: 6,
  ambiguous: false,
  top_score: 68,
  second_score: 62,
  risk: 20,
  priority: "P2",
  album_key: null,
  reason: null,
  current: current("Old Pending"),
  proposals: proposals("New Pending"),
};

/** 一条已处理记录。`resolution` 决定页面上算「已接受」还是「已跳过」。 */
const resolvedItem = (trackId: number, resolution: "accepted" | "applied" | "dismissed", title: string) => ({
  track_id: trackId,
  score: 80,
  current: current(title),
  proposals: proposals(`${title} (new)`),
  resolution,
  resolved_at: 1_760_000_000 + trackId,
});

test.describe("#493 复核页已处理", () => {
  test("[OL-13:resolved-persisted] 已处理列表来自接口，刷新后仍然可见", async ({ page }) => {
    await page.route("**/api/scrape/proposals*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ items: [pendingItem], total: 1, limit: 500, offset: 0, has_more: false }),
      }),
    );

    let resolvedCalls = 0;
    await page.route("**/api/scrape/resolved*", (route) => {
      resolvedCalls += 1;
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: [resolvedItem(902, "accepted", "Old Accepted"), resolvedItem(903, "dismissed", "Old Dismissed")],
          total: 2,
        }),
      });
    });

    await page.goto("/review");
    await expectShell(page);
    await tid(page, "review-tab-handled").click();
    await expect(tid(page, "review-row-902")).toBeVisible();
    await expect(tid(page, "review-row-903")).toBeVisible();

    // 刷新：内存里的东西一定会没，只有真的读了后端才还在
    await page.reload();
    await expectShell(page);
    await tid(page, "review-tab-handled").click();
    await expect(tid(page, "review-row-902")).toBeVisible();
    await expect(tid(page, "review-row-903")).toBeVisible();
    expect(resolvedCalls, "已处理列表必须真的走 /api/scrape/resolved").toBeGreaterThan(0);
  });
});
