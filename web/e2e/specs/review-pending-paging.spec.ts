/**
 * #860 / #1 用户故事 26：复核队列（待确认）能翻到第 201 条以后。
 *
 * 病根不是「界面少个按钮」，而是前端只发 `limit`、从不发 `offset`：
 * `api_scrape_proposals` 把 limit 夹到 `review.queue_max`（默认 200），
 * 所以第 201 条以后在界面上**处理不到**，只剩一句「超过本批预算」。
 *
 * oracle 是**页面发出的请求参数**：后端桩照真实 handler 的行为把 limit 夹在 1..200，
 * 并按 offset 切片（桩比后端宽松就是假绿——见 resolvedPaging.ts 的注释）。
 */
import { test, expect } from "../fixtures";
import { tid, expectShell } from "../helpers/selectors";

type Current = { title: string; artist: string; album: string };

const current = (title: string): Current => ({ title, artist: "E2E Artist", album: "E2E Album" });

/** 250 条待确认建议，按 risk 降序（与后端 `ORDER BY risk DESC, score DESC, track_id` 同序）。 */
const total = 250;
const allItems = Array.from({ length: total }, (_, i) => {
  const id = 1000 + i;
  return {
    track_id: id,
    score: 90 - i * 0.1,
    margin: 5,
    ambiguous: false,
    top_score: 95,
    second_score: 90,
    risk: 100 - i * 0.3,
    priority: "P2",
    album_key: null,
    reason: null,
    current: current(`Old ${id}`),
    proposals: [
      {
        field: "title",
        from: null,
        to: `New ${id}`,
        source: "MusicBrainz",
        script_only: false,
      },
    ],
  };
});

test.describe("#860 待确认队列分页", () => {
  test("[OL-26:queue-paging] 加载更多按 offset 取第 201 条以后，且第 201 条真的可处理", async ({
    page,
  }) => {
    const requests: { limit: number; offset: number }[] = [];
    await page.route("**/api/scrape/proposals*", (route) => {
      const url = new URL(route.request().url());
      const asked = Number(url.searchParams.get("limit") ?? "100");
      const offset = Number(url.searchParams.get("offset") ?? "0");
      requests.push({ limit: asked, offset });
      // 照真实 handler 的行为桩：limit 夹在 1..200（review.queue_max 默认 200），
      // 再按 offset 切片；has_more 用全表 total 算。
      const limit = Math.min(Math.max(asked, 1), 200);
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: allItems.slice(offset, offset + limit),
          total,
          limit,
          offset,
          has_more: offset + limit < total,
        }),
      });
    });
    await page.route("**/api/scrape/resolved*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ items: [], total: 0 }),
      }),
    );
    const dismissCalls: { track_id?: number }[] = [];
    await page.route("**/api/scrape/dismiss", async (route) => {
      dismissCalls.push(JSON.parse(route.request().postData() ?? "{}"));
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ ok: true }),
      });
    });

    await page.goto("/review");
    await expectShell(page);

    // 第一页 = 风险最高的 200 条；风险最低的那条（第 250 条）还看不到
    await expect(tid(page, "review-row-1000")).toBeVisible();
    await expect(tid(page, "review-row-1249")).toHaveCount(0);

    // 入口必须说清「还有多少」以及「已加载 / 共多少」
    const more = tid(page, "review-pending-more");
    await expect(more).toBeVisible();
    await expect(more).toContainText("50");
    await expect(tid(page, "review-pending-count")).toContainText("200 / 250");

    await more.click();

    // 第 201 条以后真的渲染出来了
    await expect(tid(page, "review-row-1249")).toBeVisible();
    await expect(tid(page, "review-pending-count")).toHaveCount(0);
    // 关键：翻页靠 offset，不是靠放大 limit（放大也会被后端夹回 200）
    const maxOffset = Math.max(...requests.map((r) => r.offset));
    expect(maxOffset, `请求过的 offset: ${requests.map((r) => r.offset).join(", ")}`).toBeGreaterThanOrEqual(200);
    expect(Math.max(...requests.map((r) => r.limit))).toBeLessThanOrEqual(200);
    // 钉住「每页就是一页」：把 loadMore 的 limit 改成 100 时这条会红（否则多翻几次也能绿）。
    expect(
      requests.slice(1).every((r) => r.limit === 200),
      `翻页请求的 limit: ${requests.slice(1).map((r) => r.limit).join(", ")}`,
    ).toBe(true);

    // 追加进来的行不是摆设：能直接跳过（沿用现有行组件）
    await tid(page, "review-row-skip-1249").click();
    await expect.poll(() => dismissCalls.length).toBeGreaterThan(0);
    expect(dismissCalls[0]?.track_id, "跳过必须带上这一行的 id").toBe(1249);

    // 处理一条后列表重置回第一页：否则活表的 offset 会整体错位、漏掉行
    await expect(tid(page, "review-row-1249")).toHaveCount(0);
    await expect
      .poll(() => requests[requests.length - 1]?.offset)
      .toBe(0);
  });

  /**
   * 队列是活表：翻页期间后台又产出了新建议 ⇒ 第二页带回来的 `total` 比第一页大。
   * 若还用第一页那份过期 total 算「还有没有更多」，按钮会在还剩 2 条时消失，
   * 第 251 条又一次「看得到总数、处理不到」。
   */
  test("[OL-26:queue-paging-growth] 翻页期间队列变长时按钮不提前消失（用最新 total）", async ({
    page,
  }) => {
    await page.route("**/api/scrape/proposals*", (route) => {
      const url = new URL(route.request().url());
      const offset = Number(url.searchParams.get("offset") ?? "0");
      const asked = Number(url.searchParams.get("limit") ?? "100");
      const limit = Math.min(Math.max(asked, 1), 200);
      // 第二页时后台新增了 2 条：total 250 → 252，后端照旧按 offset 切片
      const nowTotal = offset > 0 ? total + 2 : total;
      const items = offset > 0 ? allItems.slice(offset, offset + limit) : allItems.slice(0, limit);
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items,
          total: nowTotal,
          limit,
          offset,
          has_more: offset + items.length < nowTotal,
        }),
      });
    });
    await page.route("**/api/scrape/resolved*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ items: [], total: 0 }),
      }),
    );

    await page.goto("/review");
    await expectShell(page);
    await expect(tid(page, "review-pending-count")).toContainText("200 / 250");

    const more = tid(page, "review-pending-more");
    await more.click();

    // 已加载 250 / 最新 total 252 ⇒ 还剩 2 条，按钮必须还在
    await expect(tid(page, "review-pending-count")).toContainText("250 / 252");
    await expect(more).toBeVisible();
    await expect(more).toContainText("2");
  });
});
