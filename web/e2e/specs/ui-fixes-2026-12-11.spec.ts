/**
 * 2026-12-11 全界面审计后的**持久回归**（4 条修复各一条）。
 *
 * 审计脚本 `audits/exhaustive-sweep.spec.ts` 不进门禁；这里只留能用 testid
 * 稳定断言的回归点，避免三语切换后失效。
 */
import { test, expect } from "../fixtures";
import { tid } from "../helpers/selectors";

test.describe("2026-12-11 UI 审计修复回归", () => {
  test("[OL-02:duplicates-real-page] /duplicates 是真实页面，/locks 仍是别名", async ({ page }) => {
    await page.goto("/duplicates");
    await expect(page).toHaveURL(/\/duplicates$/);
    await expect(tid(page, "duplicates-console")).toBeVisible();

    await page.goto("/locks");
    await expect(page).toHaveURL(/\/library\?smart=locked$/);

    await page.goto("/import/map");
    await expect(page).toHaveURL(/\/import$/);
  });

  test("[OL-12:select-all-visible] 复核批量条有可见的全选按钮，且能全选/取消当前视图", async ({
    page,
  }) => {
    const payload = {
      items: [
        {
          track_id: 901,
          score: 0.9,
          current: { title: "甲", artist: "A", album: "专辑" },
          proposals: [{ field: "album", from: "专辑", to: "专辑（重制）", source: "musicbrainz" }],
          album_key: "专辑",
        },
        {
          track_id: 902,
          score: 0.8,
          current: { title: "乙", artist: "B", album: null },
          proposals: [{ field: "album", from: null, to: "另一张", source: "discogs" }],
          album_key: "另一张",
        },
      ],
      total: 2,
      limit: 200,
      has_more: false,
    };
    await page.route("**/api/scrape/proposals*", (route) =>
      route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(payload) }),
    );
    await page.route("**/api/scrape/resolved*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ items: [], total: 0 }),
      }),
    );
    await page.route("**/api/shadow/report*", (route) =>
      route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ groups: 0 }) }),
    );

    await page.goto("/review");
    const all = tid(page, "review-select-all-visible");
    await expect(all).toBeVisible();
    await expect(all).toHaveText("全选当前视图");

    await all.click();
    await expect(all).toHaveText("取消全选");
    await expect(page.locator(".batch .range")).toContainText("已选 2");

    await all.click();
    await expect(all).toHaveText("全选当前视图");
    await expect(page.locator(".batch .range")).toContainText("已选 0");

    // 表头勾选仍保留在 DOM（卡片布局隐藏），但不能成为唯一入口
    await expect(tid(page, "review-select-all")).toHaveCount(1);
  });

  test("[OL-20:mtlib-friendly-error] 非法 .mtlib 给可读提示，不暴露后端原始报文", async ({
    page,
  }) => {
    await page.goto("/import");
    await tid(page, "import-file-mtlib").setInputFiles({
      name: "broken.mtlib",
      mimeType: "application/json",
      buffer: Buffer.from("not-json"),
    });
    const msg = tid(page, "import-mtlib-msg");
    await expect(msg).toBeVisible();
    await expect(msg).toContainText("不是有效的 .mtlib 文件");
    await expect(msg).not.toContainText("API 400");
  });

  test("[OL-01:no-dead-controls] 登录页不再渲染假开关与自链接", async ({ anonymousPage }) => {
    await anonymousPage.goto("/login");
    await expect(tid(anonymousPage, "login-session-note")).toBeVisible();
    await expect(anonymousPage.locator(".auth-card .switch")).toHaveCount(0);
    await expect(anonymousPage.locator(".auth-card a")).toHaveCount(0);
  });
});
