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

  test("[OL-13:handled-restore] 忽略的项能放回复核队列；已写库的只给回退出口", async ({ page }) => {
    // 后端状态用可变变量承载：恢复成功后 resolved 接口不再返回这一条 ——
    // 断言的是「界面跟着后端变」，而不是「界面自己把行删了」
    let handledItems = [
      resolvedItem(902, "accepted", "Old Accepted"),
      resolvedItem(903, "dismissed", "Old Dismissed"),
      resolvedItem(905, "applied", "Old Applied"),
    ];
    await page.route("**/api/scrape/resolved*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ items: handledItems, total: handledItems.length }),
      }),
    );
    await page.route("**/api/scrape/proposals*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ items: [], total: 0, limit: 500, offset: 0, has_more: false }),
      }),
    );

    const restoreCalls: { track_id?: number }[] = [];
    await page.route("**/api/scrape/restore", async (route) => {
      restoreCalls.push(JSON.parse(route.request().postData() ?? "{}"));
      handledItems = handledItems.filter((it) => it.track_id !== 903);
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ ok: true, track_id: 903, restored: true, status: "pending" }),
      });
    });

    await page.goto("/review");
    await expectShell(page);
    await tid(page, "review-tab-handled").click();
    await expect(tid(page, "review-row-903")).toBeVisible();

    // 已接受的标签已经落库：不给「恢复」按钮，只给「去回退」出口
    await expect(tid(page, "review-row-revert-902")).toBeVisible();
    await expect(tid(page, "review-row-restore-902")).toHaveCount(0);
    // 状态文案不要露后端标识（accepted / applied / dismissed）
    await expect(tid(page, "review-row-resolution-902")).toHaveText("已接受（未写盘）");
    // 忽略是可逆的：给「恢复」
    await expect(tid(page, "review-row-restore-903")).toBeVisible();
    await expect(tid(page, "review-row-resolution-903")).toHaveText("已忽略");
    // 已写盘同理：不是「可恢复」，而是「去回退」
    await expect(tid(page, "review-row-resolution-905")).toHaveText("已写入文件");
    await expect(tid(page, "review-row-revert-905")).toBeVisible();
    // 批量跳过在「已处理」里必须禁用：否则一条已接受的项会被改写成「忽略」
    await expect(tid(page, "review-skip-all")).toBeDisabled();
    await expect(tid(page, "review-accept-all")).toBeDisabled();

    await tid(page, "review-row-restore-903").click();
    await expect.poll(() => restoreCalls.length).toBeGreaterThan(0);
    expect(restoreCalls[0]?.track_id, "恢复必须带上曲目 id").toBe(903);
    // 后端已翻回 pending → 这一行离开「已处理」
    await expect(tid(page, "review-row-903")).toHaveCount(0);
    await expect(tid(page, "review-msg")).toContainText("已放回复核队列");
  });

  test("[OL-13:handled-restore-refused] 后端拒绝恢复时说明原因，界面不得比后端乐观", async ({ page }) => {
    await page.route("**/api/scrape/resolved*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ items: [resolvedItem(904, "dismissed", "Raced Dismissed")], total: 1 }),
      }),
    );
    await page.route("**/api/scrape/proposals*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ items: [], total: 0, limit: 500, offset: 0, has_more: false }),
      }),
    );
    // 并发下别人先接受了：后端回 409 already_resolved
    await page.route("**/api/scrape/restore", (route) =>
      route.fulfill({
        status: 409,
        contentType: "application/json",
        body: JSON.stringify({
          ok: false,
          error: true,
          reason: "already_resolved",
          resolved_as: "accepted",
          message: "already written",
        }),
      }),
    );

    await page.goto("/review");
    await expectShell(page);
    await tid(page, "review-tab-handled").click();
    await tid(page, "review-row-restore-904").click();

    await expect(tid(page, "review-msg")).toContainText("版本回退");
    // 没恢复成功：行必须还在，不能假装已经从已处理里消失
    await expect(tid(page, "review-row-904")).toBeVisible();
  });

  test("[OL-13:handled-no-dismiss] 已处理页签的键盘 S/R 与移动端底栏不能再改写结论", async ({ page }) => {
    await page.route("**/api/scrape/resolved*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: [resolvedItem(906, "accepted", "Guarded Accepted"), resolvedItem(907, "dismissed", "Guarded Dismissed")],
          total: 2,
        }),
      }),
    );
    await page.route("**/api/scrape/proposals*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ items: [], total: 0, limit: 500, offset: 0, has_more: false }),
      }),
    );
    // dismiss 是「改写结论」的那个请求：本用例的 oracle 就是它一次都不许发出
    const dismissCalls: { track_id?: number }[] = [];
    await page.route("**/api/scrape/dismiss", async (route) => {
      dismissCalls.push(JSON.parse(route.request().postData() ?? "{}"));
      await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ ok: true }) });
    });

    await page.goto("/review");
    await expectShell(page);
    await tid(page, "review-tab-handled").click();
    await expect(tid(page, "review-row-906")).toBeVisible();

    // 选中一条已接受的项，再按 S / R：这是 #549 R4 的复现路径
    await tid(page, "review-row-906").click();
    await page.keyboard.press("s");
    await page.keyboard.press("r");
    await expect(tid(page, "review-row-906")).toBeVisible();
    expect(dismissCalls, "已处理的项按 S/R 不能发出 dismiss").toHaveLength(0);

    // 移动端底栏「跳过」同理：按钮必须提前禁用（点它不经过键盘流）
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(tid(page, "mbar-skip")).toBeDisabled();
    // 行内也不该有「跳过」按钮：已处理项只给恢复 / 去回退
    await expect(tid(page, "review-row-skip-906")).toHaveCount(0);
  });

  test("[OL-13:handled-readonly-restore] 只读挂载下「恢复」仍可用（只动建议行）", async ({ page }) => {
    await page.route("**/api/me", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ ok: true, read_only: true, data_dir: "" }),
      }),
    );
    await page.route("**/api/scrape/resolved*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ items: [resolvedItem(908, "dismissed", "Readonly Dismissed")], total: 1 }),
      }),
    );
    await page.route("**/api/scrape/proposals*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ items: [], total: 0, limit: 500, offset: 0, has_more: false }),
      }),
    );

    await page.goto("/review");
    await expectShell(page);
    await tid(page, "review-tab-handled").click();
    await expect(tid(page, "review-row-908")).toBeVisible();
    // #313 / ADR-0003：只读只拦改音频文件的写入。恢复只把建议行翻回待确认，
    // 标签与文件一个都不碰，所以不能像「接受 / 跳过」那样提前禁用——
    // 否则只读挂载下能忽略、却不能撤销忽略。
    await expect(tid(page, "review-row-restore-908")).toBeEnabled();
  });
});

/** 造 N 条已处理记录（id 从 base 起递增）。 */
const manyResolved = (n: number, base = 1000) =>
  Array.from({ length: n }, (_, i) => resolvedItem(base + i, "dismissed", `Old ${base + i}`));

test.describe("#536 已处理分页", () => {
  /**
   * #536 第 4 条：处理记录超过一页时，更早的那些以前**根本取不到**。
   *
   * 残余单把原因记成「客户端硬编码 limit:200」，于是「加个加载更多即可」。但真正的
   * 病因是后端没有 offset 且把 limit 夹在 200 —— 只改前端照样翻不动。所以这里
   * 断言的是**请求参数真的变大了**（而不是「界面上有个按钮」）：limit 若仍卡在 200，
   * 第 451 条永远不会出现在响应里。
   */
  test("[OL-36:resolved-paging] 加载更多会请求更大窗口，更早的记录真的出现在页面上", async ({
    page,
  }) => {
    const total = 450;
    const limits: number[] = [];
    const offsets: number[] = [];
    await page.route("**/api/scrape/proposals*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ items: [], total: 0, limit: 500, offset: 0, has_more: false }),
      }),
    );
    await page.route("**/api/scrape/resolved*", (route) => {
      const url = new URL(route.request().url());
      const asked = Number(url.searchParams.get("limit") ?? "50");
      const offset = Number(url.searchParams.get("offset") ?? "0");
      limits.push(asked);
      offsets.push(offset);
      // 照**真实 handler** 的行为桩：它把 limit 夹在 1..200，再按 offset 跳过。
      // 曾经这里写成 `slice(0, limit)`（假设 limit=400 会兑现 400 行），于是
      // 「放大 limit 但不发 offset」的实现也能全绿 —— 桩比后端宽松就是假绿。
      const limit = Math.min(Math.max(asked, 1), 200);
      const all = manyResolved(total).reverse(); // ORDER BY updated_at DESC
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ items: all.slice(offset, offset + limit), total }),
      });
    });

    await page.goto("/review");
    await expectShell(page);
    await tid(page, "review-tab-handled").click();

    // 第一页取的是最新的一批：最新的在，最早的（id 1000）还看不到
    await expect(tid(page, "review-row-1449")).toBeVisible();
    await expect(tid(page, "review-row-1000")).toHaveCount(0);

    // 入口必须告诉用户「还有 250 条」—— total 是全量计数，与已加载页无关
    const more = tid(page, "review-resolved-more");
    await expect(more).toBeVisible();
    await expect(more).toContainText("250");
    // 「已加载 200 / 共 450」：光说「还有 250 条」时，用户分不清「真还有」
    // 「加载失败」和「到头了按钮没消失」
    await expect(tid(page, "review-resolved-count")).toContainText("200 / 450");

    // 翻两次：200 → 400 → 600，第三次请求才盖住最早那条（id 1000）
    await more.click();
    await expect(more).toContainText("50");
    await more.click();

    // 窗口/游标推进后，最早那条必须真的出现（用户能感到的变化）
    await expect(tid(page, "review-row-1000")).toBeVisible();
    // 关键：每次都按 offset 翻，不是靠放大 limit（放大也会被后端夹回 200）
    expect(
      Math.max(...offsets),
      `请求过的 offset: ${offsets.join(", ")}`,
    ).toBeGreaterThan(0);
    expect(Math.max(...limits), `请求过的 limit: ${limits.join(", ")}`).toBeLessThanOrEqual(200);
    // 不再有「还有更多」：450 条都加载完了
    await expect(more).toHaveCount(0);
  });

  /**
   * #613 R1：**先翻页、再恢复第二页的项**这条路径零覆盖。
   *
   * 现存 5 条用例里「恢复」与「翻页」是分开的：删掉 `refresh()` 里的
   * `setResolvedPages([])` 后，用户翻到第二页、恢复其中一条，那条**仍留在**
   * 「已处理」列表里（界面 400 行含该 id，后端只剩 399 行），而单测与其它 e2e 全绿。
   *
   * 这里的 oracle 有两条，缺一条就会被「行消失」的假象骗过：
   *  ① 被恢复的那条离开列表；
   *  ② 第二页那些**只存在于追加页**的行也一起消失（列表真的回到第一页重取）。
   *     只断言 ① 的话，把 `setResolvedPages([])` 删掉仍可能因为第一页重取后
   *     该行不在第一页而恰好「消失」，但第二页的旧行会留在屏幕上。
   */
  test("[OL-36:resolved-paging-restore] 翻到第二页后恢复其中一条：它离开「已处理」，列表回到第一页重取", async ({
    page,
  }) => {
    // 后端状态用可变数组承载：恢复成功后 resolved 接口不再返回这一条。
    let backend = manyResolved(450).reverse(); // ORDER BY updated_at DESC：1449 → 1000
    const offsets: number[] = [];
    await page.route("**/api/scrape/proposals*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ items: [], total: 0, limit: 500, offset: 0, has_more: false }),
      }),
    );
    await page.route("**/api/scrape/resolved*", (route) => {
      const url = new URL(route.request().url());
      const asked = Number(url.searchParams.get("limit") ?? "50");
      const offset = Number(url.searchParams.get("offset") ?? "0");
      offsets.push(offset);
      // 照真实 handler：limit 夹在 1..200，按 offset 跳过。
      const limit = Math.min(Math.max(asked, 1), 200);
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ items: backend.slice(offset, offset + limit), total: backend.length }),
      });
    });
    const restored: number[] = [];
    await page.route("**/api/scrape/restore", (route) => {
      const body = JSON.parse(route.request().postData() ?? "{}") as { track_id?: number };
      const id = Number(body.track_id);
      restored.push(id);
      backend = backend.filter((it) => it.track_id !== id);
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ ok: true, track_id: id, restored: true, status: "pending" }),
      });
    });

    await page.goto("/review");
    await expectShell(page);
    await tid(page, "review-tab-handled").click();

    // 第一页 200 条：1449 → 1250；第二页才是 1249 → 1050
    await expect(tid(page, "review-row-1449")).toBeVisible();
    await expect(tid(page, "review-row-1249")).toHaveCount(0);
    await tid(page, "review-resolved-more").click();
    await expect(tid(page, "review-row-1249")).toBeVisible();
    // 只在第二页的尾巴：用来证明「追加页真的被丢掉」，而不是只少了一行
    await expect(tid(page, "review-row-1050")).toBeVisible();

    // 恢复第二页里的这一条
    await tid(page, "review-row-restore-1249").click();
    await expect.poll(() => restored.length).toBeGreaterThan(0);
    expect(restored[0], "恢复必须带上曲目 id").toBe(1249);

    // ① 被恢复的那条离开「已处理」
    await expect(tid(page, "review-row-1249")).toHaveCount(0);
    // ② 第二页的旧行不许赖在屏幕上（列表回到第一页重取）
    await expect(tid(page, "review-row-1050")).toHaveCount(0);
    // ③ 计数跟着后端变：恢复后全量是 449 而不是旧的 450（只断言「少了一行」会漏掉
    //    计数仍拿旧 total 的情况 —— issue 症状里正是「界面说 400 行、后端只剩 399」）
    await expect(tid(page, "review-resolved-count")).toContainText("200 / 449");
    // 重取从第一页开始：offset=0 的请求出现过不止一次（首屏 + 恢复后刷新）
    expect(
      offsets.filter((o) => o === 0).length,
      `请求过的 offset: ${offsets.join(", ")}`,
    ).toBeGreaterThan(1);
  });
});