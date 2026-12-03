/**
 * OL-31 · #487 验收 2：曲目表的键盘流。
 *
 * 钉住三件事（用户可见）：
 *  1. 行是 Tab 焦点站（tabindex=0，能拿到焦点）；
 *  2. Space 勾选 → 批量条出现、计数 +1、aria-checked 同步；
 *  3. Enter 打开曲目详情。
 *
 * 只读面：建一次性库 + 扫描 fixtures，不写盘、不改标签。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import { tid, expectShell } from "../helpers/selectors";
import type { Page } from "playwright";

const libName = (prefix: string) => `${prefix}-${Date.now()}-${Math.floor(Math.random() * 1000)}`;

/** 顶栏库切换器：菜单是按需挂载的，先开再点目标库。 */
async function switchLibrary(page: Page, id: number) {
  await tid(page, "library-switcher").click();
  await expect(tid(page, "library-menu")).toBeVisible();
  await tid(page, `library-menu-item-${id}`).click();
  await expect(tid(page, "library-menu")).toBeHidden();
}

test.describe("OL-31 曲目表键盘流（#487）", () => {
  test("[OL-31:row-keys] 行可聚焦：Space 勾选出现批量条，Enter 打开详情", async ({ page, api }) => {
    const lib = await api.createLibrary(libName("ol31-keys"), MUSIC_DIR);
    try {
      const scan = await api.scan(lib.id);
      expect(scan.job_id, "扫描应返回 job_id").toBeGreaterThan(0);
      await expect
        .poll(async () => (await api.job(scan.job_id!)).status, {
          timeout: 60_000,
          intervals: [500, 1000],
          message: `job ${scan.job_id} 未在 60 秒内到终态`,
        })
        .toBe("done");

      await page.goto("/library");
      await expectShell(page);
      await switchLibrary(page, lib.id);

      // 用旧版就存在的 .trow 定位：换成 data-testid 会让「base 上找不到元素」
      // 变成结构性红（模块缺失式），那就证明不了行为差异。
      const rows = page.locator(".trow");
      await expect(rows.first(), "扫描后曲目表应出现行").toBeVisible();

      const first = rows.first();
      await expect(first, "行必须是 Tab 焦点站").toHaveAttribute("tabindex", "0");

      // 1) Space 勾选：批量条出现、计数 +1、aria-checked 同步
      await first.focus();
      await expect(first).toBeFocused();
      const box = first.getByRole("checkbox");
      await expect(box).toHaveAttribute("aria-checked", "false");

      await page.keyboard.press("Space");
      await expect(tid(page, "library-selected"), "Space 应勾选当前行").toHaveText("1");
      await expect(box).toHaveAttribute("aria-checked", "true");
      await expect(tid(page, "batch-bar"), "有选中后批量操作条出现").toBeVisible();

      // 2) 再按一次 Space 取消勾选
      await page.keyboard.press("Space");
      await expect(tid(page, "library-selected")).toHaveText("0");
      await expect(tid(page, "batch-bar")).toBeHidden();

      // 3) Enter 打开详情
      await page.keyboard.press("Enter");
      await expect(page).toHaveURL(/\/track\/\d+$/);
    } finally {
      await api.deleteLibrary(lib.id);
    }
  });
});
