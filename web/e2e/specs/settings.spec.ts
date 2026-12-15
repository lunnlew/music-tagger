/**
 * Iter 2 · 设置面（OL-27 主题/语言/密度，OL-28 自动化 L0-L3 / watch / 数字边界）。
 *
 * 选择器只用 data-testid；语言切换会触发整页 reload，断言全部基于
 * localStorage / <html> data-* / API 配置真值，不依赖任何可见文案。
 * 文案翻译的完整性由构建守卫 check-i18n.mjs 单独负责。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import { tid } from "../helpers/selectors";
import { driveInputCase } from "../helpers/input-matrix";
import type { TestApi } from "../helpers/api";
import type { Page } from "playwright/test";

void MUSIC_DIR; // 本 spec 不建库；保留契约要求的导入

async function configValue(api: TestApi, key: string): Promise<string | undefined> {
  const cfg = await api.get<{ items: Array<{ key: string; value: string }> }>("/api/config");
  return cfg.items.find((item) => item.key === key)?.value;
}

async function openSettings(page: Page, route = "/settings"): Promise<void> {
  await page.goto(route);
  await expect(page).toHaveURL(new RegExp(`${route}$`));
  await tid(page, "app-shell").waitFor({ state: "visible" });
}

test.describe("Iter 2 设置与自动化 [OL-27][OL-28]", () => {
  test("[OL-27:no-mixed-language] 主题/密度/语言三语切换后刷新仍保持单一偏好", async ({ page }) => {
    await openSettings(page);

    await tid(page, "settings-theme-dark").click();
    await expect
      .poll(() => page.evaluate(() => document.documentElement.dataset.theme ?? ""))
      .toBe("dark");
    await tid(page, "settings-density-compact").click();
    await expect
      .poll(() => page.evaluate(() => document.documentElement.dataset.density ?? ""))
      .toBe("compact");

    // 三语逐一切换：每次都是整页重载，偏好必须原样持久化。
    // 「无混排」的可判定口径 = 单一 localStorage 语言值 + reload 后外壳完整；
    // 文案字典一致性由 build 守卫 check-i18n.mjs 覆盖。
    for (const lang of ["zh-Hans", "zh-Hant", "en"]) {
      await tid(page, `settings-lang-${lang}`).click();
      await page.waitForLoadState("domcontentloaded");
      await expect(page).toHaveURL(/\/settings$/);
      await tid(page, "app-shell").waitFor({ state: "visible" });
      await expect
        .poll(() => page.evaluate(() => localStorage.getItem("mt.lang")))
        .toBe(lang);
      await expect
        .poll(() => page.evaluate(() => document.documentElement.dataset.theme ?? ""))
        .toBe("dark");
      await expect
        .poll(() => page.evaluate(() => document.documentElement.dataset.density ?? ""))
        .toBe("compact");
    }

    await page.reload();
    await tid(page, "app-shell").waitFor({ state: "visible" });
    expect(await page.evaluate(() => localStorage.getItem("mt.lang"))).toBe("en");
    expect(await page.evaluate(() => document.documentElement.dataset.theme)).toBe("dark");
    expect(await page.evaluate(() => document.documentElement.dataset.density)).toBe("compact");
  });

  test("[OL-28:invalid-number] 非法时段写入失败给出提示且配置真值不变", async ({ page, api }) => {
    const before = await configValue(api, "batch.quiet_hours");

    // 只让 PUT 失败，GET 照常：断言 UI 错误与 API 真值都不被污染。
    await page.route("**/api/config", async (route) => {
      if (route.request().method() === "PUT") {
        await route.fulfill({
          status: 400,
          contentType: "application/json",
          body: '{"error":"invalid number"}',
        });
        return;
      }
      await route.continue();
    });

    await openSettings(page, "/settings-automation");
    await driveInputCase(tid(page, "auto-quiet-hours"), "input", {
      branch: "invalid",
      value: "99:99-not-a-time",
      // 该控件是 text input（区间 "02:00-06:00" 不是单一 time 值），浏览器不会清空非法串；
      // 断言原样保留，由服务端校验失败提示与配置真值不变承担正确性。
      expected: "99:99-not-a-time",
    });
    await expect(tid(page, "auto-cfg-msg")).toBeVisible();
    await expect
      .poll(async () => configValue(api, "batch.quiet_hours"))
      .toBe(before);
  });

  test("[OL-28:boundary] L0-L3 / watch 可切换，数字控件上下界写入并可刷新读回", async ({ page, api }) => {
    await openSettings(page, "/settings-automation");

    // 级别切换：UI 按钮 + API 配置双断言
    for (const level of [0, 1, 2, 3]) {
      await tid(page, `auto-level-${level}`).click();
      await expect
        .poll(async () => {
          const cfg = await api.get<{ level: number }>("/api/automation/config");
          return cfg.level;
        })
        .toBe(level);
    }

    // watch 开关：改动立即写入 /api/config（按当前值决定点或不点，避免依赖初始状态）
    const watchNow = await configValue(api, "watch.enabled");
    const watchTarget = watchNow === "1" ? "0" : "1";
    await tid(page, "auto-watch-enabled").click();
    await expect
      .poll(async () => configValue(api, "watch.enabled"))
      .toBe(watchTarget);
    await expect(tid(page, "auto-watch-enabled")).toBeVisible();

    // range 不支持 fill：矩阵助手用原生 setter，浏览器把越界值夹到 min/max
    await driveInputCase(tid(page, "auto-min-confidence"), "range", {
      branch: "boundary",
      value: "999",
      expected: "100",
    });
    await expect
      .poll(async () => configValue(api, "policy.min_confidence"))
      .toBe("1");

    await driveInputCase(tid(page, "auto-min-confidence"), "range", {
      branch: "boundary",
      value: "-50",
      expected: "70",
    });
    await expect
      .poll(async () => configValue(api, "policy.min_confidence"))
      .toBe("0.7");

    await driveInputCase(tid(page, "auto-batch-max-tracks"), "range", {
      branch: "boundary",
      value: "99999",
      expected: "2000",
    });
    await expect
      .poll(async () => configValue(api, "batch.max_tracks"))
      .toBe("2000");

    await driveInputCase(tid(page, "auto-batch-max-tracks"), "range", {
      branch: "boundary",
      value: "0",
      expected: "50",
    });
    await expect
      .poll(async () => configValue(api, "batch.max_tracks"))
      .toBe("50");

    await page.reload();
    await tid(page, "app-shell").waitFor({ state: "visible" });
    await expect(tid(page, "auto-min-confidence")).toHaveValue("70");
    await expect(tid(page, "auto-batch-max-tracks")).toHaveValue("50");
    await expect(tid(page, "auto-state-badge")).toBeVisible();
  });
});
