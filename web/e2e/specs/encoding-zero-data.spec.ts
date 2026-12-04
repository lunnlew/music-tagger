/**
 * #487 验收 1 后半：0 数据的一律禁用。
 *
 * 编码页「执行修复」在没有任何可自动修复条目时必须禁用；有 repair 行时恢复可用。
 * 体检结果用路由桩固定，避免依赖夹具库的真实编码状态（只验按钮的可用性口径）。
 */
import { test, expect } from "../fixtures";
import type { Page } from "playwright";

import { tid } from "../helpers/selectors";

type EncRow = {
  track_id: number;
  path: string;
  field: string;
  current: string;
  proposed: string | null;
  status: string;
  candidates: string[];
};

const scanBody = (rows: EncRow[]) => ({
  rows,
  scanned: rows.length,
  repair: rows.filter((r) => r.status === "repair").length,
  ambiguous: rows.filter((r) => r.status === "ambiguous").length,
});

async function stubScan(page: Page, rows: EncRow[]) {
  await page.route("**/api/encoding/scan", (route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify(scanBody(rows)),
    }),
  );
}

test.describe("#487 编码页 0 数据禁用", () => {
  test("[OL-33:encoding-zero-data] 没有可修复条目时「执行修复」禁用", async ({ page }) => {
    await stubScan(page, []);
    await page.goto("/encoding");
    await expect(tid(page, "app-shell")).toBeVisible();
    await expect(tid(page, "encoding-fix")).toBeDisabled();
  });

  test("[OL-33:encoding-zero-data] 有可修复条目时「执行修复」可用", async ({ page }) => {
    await stubScan(page, [
      {
        track_id: 1,
        path: "/e2e/mojibake.flac",
        field: "title",
        current: "Ã©tÃ©",
        proposed: "été",
        status: "repair",
        candidates: [],
      },
    ]);
    await page.goto("/encoding");
    await expect(tid(page, "app-shell")).toBeVisible();
    await expect(tid(page, "encoding-fix")).toBeEnabled();
  });
});
