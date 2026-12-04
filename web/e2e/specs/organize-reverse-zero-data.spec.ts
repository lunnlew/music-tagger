/**
 * #487 验收 1 后半：整理页「恢复上次」在没有可撤销内容时禁用。
 *
 * 可用性由 `/api/organize/plan` 的 `reversible` 字段决定（后端按反向清单是否存在给出）。
 * 这里用路由桩固定两种响应，只验按钮口径，不移动真实文件。
 */
import { test, expect } from "../fixtures";
import type { Page } from "playwright";

import { tid } from "../helpers/selectors";

async function stubPlan(page: Page, reversible: boolean) {
  await page.route("**/api/organize/plan", (route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ rows: [], ok: 0, reversible }),
    }),
  );
  await page.addInitScript(() => localStorage.setItem("mt.library", "1"));
}

test.describe("#487 整理页 0 数据禁用", () => {
  test("[OL-33:organize-zero-data] 没有反向清单时「恢复上次」禁用", async ({ page }) => {
    await stubPlan(page, false);
    await page.goto("/organize");
    await expect(tid(page, "app-shell")).toBeVisible();
    await expect(tid(page, "org-reverse")).toBeDisabled();
  });

  test("[OL-33:organize-zero-data] 有反向清单时「恢复上次」可用", async ({ page }) => {
    await stubPlan(page, true);
    await page.goto("/organize");
    await expect(tid(page, "app-shell")).toBeVisible();
    await expect(tid(page, "org-reverse")).toBeEnabled();
  });
});
