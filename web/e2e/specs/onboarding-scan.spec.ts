/**
 * #482 首用旅程：onboarding 建库 → 扫描 → 结果自己收敛（不需要 F5）。
 *
 * 覆盖 issue 的验收 1–3：
 *   - 建库/扫描成功后库列表、当前库、曲目表即时收敛（不用 F5、没有手动刷新）；
 *   - 通知可点击直达结果（点铃铛里的「扫描完成」会去曲库表，而不是只标已读）；
 *   - 这条 spec 本身就是验收第 3 条要求的 e2e（onboarding → 扫描完成 → 表格出现 N 行）。
 *
 * 判定「没有刷新」的方法：跳转前在 window 上放一个标记，整页刷新会把它清空；
 * 断言它还在，就等于断言全程是 SPA 导航。
 *
 * 所有断言走 data-testid（见 helpers/selectors.ts），异步等待用 expect.poll / pollText，
 * 无固定 sleep、无中文文案 selector。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import { tid } from "../helpers/selectors";
import { pollText } from "../helpers/wait";

type NoReloadWindow = { __mtNoReload?: number };

async function scanNotifications(page: import("playwright/test").Page): Promise<number> {
  const res = await page.request.get("/api/notifications");
  expect(res.ok(), `/api/notifications -> HTTP ${res.status()}`).toBe(true);
  const body = (await res.json()) as { items: Array<{ title: string }> };
  return body.items.filter((i) => i.title === "扫描完成").length;
}

test.describe("#482 首用旅程 [OL-05][OL-06]", () => {
  test("[OL-05:onboarding][OL-06:finished] 建库扫描后表格/切换器自行收敛，且通知可点开直达结果", async ({
    page,
  }) => {
    const before = await scanNotifications(page);

    await page.goto("/onboarding");
    const name = `onb-${Date.now()}`;
    await tid(page, "onb-dir").fill(MUSIC_DIR);
    await tid(page, "onb-name").fill(name);

    // 「没有整页刷新」的探针：F5 会清掉 window 上的标记
    await page.evaluate(() => {
      (window as NoReloadWindow).__mtNoReload = 1;
    });

    await tid(page, "onb-submit").click();
    await expect(page).toHaveURL(/\/library$/, { timeout: 30_000 });

    // 1) 库切换器立刻认得新库（不用点、不用刷新）
    await expect(tid(page, "library-switcher")).toContainText(name, { timeout: 15_000 });

    // 2) 曲目表自己收敛：顶栏「共 N 首」从 0 变成真实条数
    const total = await pollText(
      tid(page, "library-total"),
      (text) => {
        const n = Number(text.replace(/,/g, "").trim());
        return Number.isFinite(n) && n > 0;
      },
      { timeout: 60_000 },
    );
    expect(Number(total.replace(/,/g, "").trim())).toBeGreaterThan(0);

    // 表格里真的有行（不是「共 N 首」和空表各说各话）
    await expect(tid(page, "library-list-total")).not.toHaveText("0");

    // 3) 全程没有整页刷新
    expect(
      await page.evaluate(() => (window as NoReloadWindow).__mtNoReload),
      "扫描收敛不应依赖整页刷新",
    ).toBe(1);

    // 4) 扫描完成的通知出现了（服务端事件真的到了）
    await expect
      .poll(() => scanNotifications(page), {
        timeout: 60_000,
        intervals: [500, 1000, 2000],
        message: "扫描完成后应有「扫描完成」通知",
      })
      .toBeGreaterThan(before);

    // 5) 通知可点击直达结果：先离开曲库页，再从铃铛点回来
    await page.goto("/jobs");
    await tid(page, "notification-bell").click();
    await tid(page, "notification-item").first().click();
    await expect(page).toHaveURL(/\/library$/, { timeout: 15_000 });
  });
});
