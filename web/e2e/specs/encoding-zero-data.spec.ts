/**
 * #487 验收 1 后半：0 数据的一律禁用。
 *
 * 编码页「执行修复」在没有任何可自动修复条目时必须禁用；有 repair 行时恢复可用。
 * 体检结果用路由桩固定，避免依赖夹具库的真实编码状态（只验按钮的可用性口径）。
 *
 * #541 第 2/6 项：禁用原因要看得见、也要走 i18n。
 *   - 「有歧义行、0 可修复」是 issue 点名的主场景（原来只测了 rows=[]）。
 *   - 原来那句中文只挂在 disabled 按钮的 title 上：Chrome 对 disabled 元素不弹
 *     tooltip（用户看不到），英文/繁体界面还会露出简体中文字面。改成一条看得见
 *     的说明，并断言它与按钮 tooltip 同源同语言。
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

/** 切到英文界面：证明「禁用原因」不是硬编码中文（#541 第 6 项）。 */
async function useEnglish(page: Page) {
  await page.addInitScript(() => {
    window.localStorage.setItem("mt.lang", "en");
  });
}

const ZERO_HINT_EN = "No auto-fixable items";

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
    // 反面：有可修复条目时不能出现「没有可自动修复的条目」——
    // 说明无条件渲染（去掉 repairRows 判据）会让它和「Apply fixes 3」同屏，测试必须红。
    // 断言用「没有 title 属性」而不是与英文常量比较：本用例在默认 zh-Hans 下跑，
    // 拿英文常量比中文永远成立，是空断言（验证第 2 轮指出）。
    await expect(tid(page, "encoding-zero-hint")).toHaveCount(0);
    await expect(tid(page, "encoding-fix")).not.toHaveAttribute("title");
  });

  test("[OL-34:encoding-zero-hint] 禁用原因看得见、且走 i18n（英文界面不露中文）", async ({ page }) => {
    await useEnglish(page);
    await stubScan(page, []);
    await page.goto("/encoding");
    await expect(tid(page, "app-shell")).toBeVisible();
    await expect(tid(page, "encoding-fix")).toBeDisabled();
    // 按钮的 tooltip 与页面上的可见说明同源、同语言：
    // 修复前这里挂的是硬编码中文（英文界面也露中文），断言红在值上。
    await expect(tid(page, "encoding-fix")).toHaveAttribute("title", ZERO_HINT_EN);
    const hint = tid(page, "encoding-zero-hint");
    await expect(hint).toBeVisible();
    await expect(hint).toHaveText(ZERO_HINT_EN);
  });

  test("[OL-34:encoding-zero-hint] 有歧义行、0 可修复时按钮仍禁用且说明可见", async ({ page }) => {
    await useEnglish(page);
    await stubScan(page, [
      {
        track_id: 2,
        path: "/e2e/ambiguous.flac",
        field: "title",
        current: "Ã©tÃ©",
        proposed: null,
        status: "ambiguous",
        candidates: ["été", "ete"],
      },
    ]);
    await page.goto("/encoding");
    await expect(tid(page, "app-shell")).toBeVisible();
    await expect(tid(page, "encoding-fix")).toBeDisabled();
    await expect(tid(page, "encoding-fix")).toHaveAttribute("title", ZERO_HINT_EN);
    await expect(tid(page, "encoding-zero-hint")).toBeVisible();
  });

  test("[OL-34:encoding-zero-hint] 重新体检失败时不再说「没有可修复的条目」", async ({ page }) => {
    // 先体检成功（0 可修复），再让 /api/encoding/scan 失败：react-query 会留着上一次的
    // data，于是 live 与 failed 同时为真。此时页面写「体检失败」，就不该再写
    // 「没有可自动修复的条目」——两者同屏是自相矛盾（验证第 1 轮实测可达）。
    await useEnglish(page);
    await stubScan(page, []);
    await page.goto("/encoding");
    await expect(tid(page, "app-shell")).toBeVisible();
    await expect(tid(page, "encoding-zero-hint")).toBeVisible();

    await page.unroute("**/api/encoding/scan");
    await page.route("**/api/encoding/scan", (route) => route.fulfill({ status: 500, body: "{}" }));
    await page.getByTestId("encoding-rescan").click();

    await expect(tid(page, "encoding-error")).toBeVisible();
    await expect(tid(page, "encoding-zero-hint")).toHaveCount(0);
    // tooltip 也要一起收敛：首次体检就失败（live=false）时按钮同样不该带这句话。
    await expect(tid(page, "encoding-fix")).not.toHaveAttribute("title");
    await expect(tid(page, "encoding-fix")).toBeDisabled();
  });
});
