/**
 * #1059：任务中心显示后台 worker 停滞告警（父单 #1024）。
 *
 * `/healthz?deep=1` 降级时回 503 + 诊断 JSON；任务中心必须把它显示出来，
 * 不能只藏在健康检查接口里。打桩只用 page.route，服务端数据不动。
 */
import { test, expect } from "../fixtures";
import { tid, expectShell } from "../helpers/selectors";

const deepHealthPattern = /\/healthz\?deep=1$/;

const degraded = {
  ok: false,
  status: "degraded",
  db_ok: true,
  db_ms: 2,
  workers_age_secs: { tags: 999, fp: 1200, scrape: 3, watchdog: 0 },
  stalled: ["tags", "fp", "scrape", "watchdog"],
  watchdog: { active: 0, timed_out: 0, last_timeout_age_secs: null },
};

const healthy = {
  ok: true,
  status: "ok",
  db_ok: true,
  db_ms: 1,
  workers_age_secs: { tags: 2, fp: 3, scrape: 1 },
  stalled: [],
  watchdog: { active: 0, timed_out: 0, last_timeout_age_secs: null },
};

test.describe("任务中心停滞告警 [#1059]", () => {
  test("[OL-30:jobs-stall-banner] deep healthz 报 stalled 时任务中心显示告警并列出 worker", async ({
    page,
  }) => {
    await page.route(deepHealthPattern, (route) =>
      route.fulfill({
        status: 503,
        contentType: "application/json",
        body: JSON.stringify(degraded),
      }),
    );

    await page.goto("/jobs");
    await expectShell(page);
    const banner = tid(page, "jobs-stall-banner");
    await expect(banner).toBeVisible();
    // 不把内部 worker key 直接给用户：显示可读名 + 最后推进秒数（#1079）
    await expect(banner).toContainText("标签补全（999 秒未推进）");
    await expect(banner).toContainText("指纹（1200 秒未推进）");
    await expect(banner).toContainText("刮削（3 秒未推进）");
    await expect(banner).toContainText("看门狗线程（0 秒未推进）");
    await expect(banner).not.toContainText("tags");
    await expect(banner).not.toContainText("fp");
    await expect(banner).not.toContainText("scrape");
    await expect(banner).not.toContainText("watchdog");
  });

  test("[OL-30:jobs-stall-unknown] 未知 worker 原样显示，缺年龄时只显示名称", async ({ page }) => {
    await page.route(deepHealthPattern, (route) =>
      route.fulfill({
        status: 503,
        contentType: "application/json",
        body: JSON.stringify({
          ...degraded,
          workers_age_secs: { tags: 999 },
          stalled: ["tags", "custom-worker", "scrape"],
        }),
      }),
    );

    await page.goto("/jobs");
    await expectShell(page);
    const banner = tid(page, "jobs-stall-banner");
    await expect(banner).toBeVisible();
    await expect(banner).toContainText("标签补全（999 秒未推进）");
    await expect(banner).toContainText("custom-worker");
    await expect(banner).not.toContainText("custom-worker（");
    // 已知 key 但缺年龄：只显示名称，不显示 0 秒/空括号
    await expect(banner).toContainText("刮削");
    await expect(banner).not.toContainText("刮削（");
  });

  test("[OL-30:jobs-stall-clear] deep healthz 正常时不显示停滞告警", async ({ page }) => {
    await page.route(deepHealthPattern, (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify(healthy),
      }),
    );

    await page.goto("/jobs");
    await expectShell(page);
    await expect(tid(page, "jobs-stall-banner")).toHaveCount(0);
  });

  test("[OL-30:jobs-health-failed] deep healthz 查询失败时显示检查失败提示而非过期停滞横幅", async ({ page }) => {
    await page.route(deepHealthPattern, (route) => route.abort());
    await page.goto("/jobs");
    await expectShell(page);
    const failed = tid(page, "jobs-health-failed");
    await expect(failed).toBeVisible();
    await expect(failed).toContainText("后台心跳检查暂时失败");
    await expect(tid(page, "jobs-stall-banner")).toHaveCount(0);
  });

  test("[OL-30:jobs-health-failed-after-stall] 已有停滞数据后查询失败：改用检查失败提示，不保留过期横幅", async ({ page }) => {
    let calls = 0;
    await page.route(deepHealthPattern, (route) => {
      calls += 1;
      if (calls === 1) {
        return route.fulfill({
          status: 503,
          contentType: "application/json",
          body: JSON.stringify(degraded),
        });
      }
      return route.abort();
    });
    await page.goto("/jobs");
    await expectShell(page);
    await expect(tid(page, "jobs-stall-banner")).toBeVisible();
    // 下一轮 15s 心跳轮询失败：旧的 stalled data 会被 React Query 保留，但 UI 必须改显检查失败提示。
    await expect(tid(page, "jobs-health-failed")).toBeVisible({ timeout: 20_000 });
    await expect(tid(page, "jobs-stall-banner")).toHaveCount(0);
  });
});
