/**
 * Iter 1 · OL-03 外壳导航（只读）。
 *
 * 左栏的每一项都在 StageRail 上带 data-testid；逐条点击验证：
 *   - URL 真的变了（含 ?view= 查询参数）；
 *   - 没有整页刷新（main frame 的 framenavigated 计数不增加）；
 *   - 激活态落在被点的那一项 / 那个视图 tab 上。
 * 断言只用 tid() + role，不碰中文可见文案与 CSS 选择器。
 */
import { test, expect } from "../fixtures";
import { tid, expectShell } from "../helpers/selectors";
import type { Page } from "playwright";

const ON = /(?:^|\s)on(?:\s|$)/;

const RAIL_ITEMS: Array<{ id: string; path: string; query?: Record<string, string> }> = [
  { id: "rail-library", path: "/library" },
  { id: "rail-review", path: "/review" },
  { id: "rail-organize", path: "/organize" },
  // #494 验收 1：这两条原先没有左栏入口（编码修复只在命令面板里、导出藏在导入页内链）。
  { id: "rail-encoding", path: "/encoding" },
  { id: "rail-gaps", path: "/gaps" },
  { id: "rail-artists", path: "/library", query: { view: "artists" } },
  { id: "rail-albums", path: "/library", query: { view: "albums" } },
  { id: "rail-folders", path: "/library", query: { view: "folders" } },
  { id: "rail-import", path: "/import" },
  { id: "rail-export", path: "/export" },
  { id: "rail-history", path: "/history" },
  { id: "rail-trash", path: "/trash" },
  { id: "rail-jobs", path: "/jobs" },
  { id: "rail-logs", path: "/logs" },
  { id: "rail-settings", path: "/settings" },
];

function waitUrl(page: Page, path: string, query?: Record<string, string>) {
  return expect
    .poll(
      () => {
        const u = new URL(page.url());
        if (u.pathname !== path) return false;
        return Object.entries(query ?? {}).every(([k, v]) => u.searchParams.get(k) === v);
      },
      {
        timeout: 10_000,
        message: `URL 未切到 ${path}${query ? "?" + new URLSearchParams(query).toString() : ""}，实际 ${page.url()}`,
      },
    )
    .toBe(true);
}

test.describe("Iter 1 [OL-03] 外壳导航", () => {
  test("[OL-03:client-route-no-reload] 点击左栏每一项都走客户端路由且不整页刷新", async ({ page }) => {
    await page.goto("/jobs"); // 起点不是 /library，保证第一项点击就有 URL 变化
    await expectShell(page);
    await expect(tid(page, "rail-nav")).toBeVisible();

    // framenavigated 在 SPA 的 pushState 上也会触发，所以它只作观测；
    // 真正的「没有整页刷新」判据是挂在 window 上的标记是否还在。
    let mainNavigations = 0;
    page.on("framenavigated", (frame) => {
      if (frame === page.mainFrame()) mainNavigations += 1;
    });
    await page.evaluate(() => {
      (window as unknown as { __e2eShellToken?: string }).__e2eShellToken = "alive";
    });

    for (const item of RAIL_ITEMS) {
      const before = page.url();
      const navBefore = mainNavigations;
      await expect(tid(page, item.id)).toBeVisible();
      await tid(page, item.id).click();
      await waitUrl(page, item.path, item.query);
      expect(page.url(), `${item.id} 点击后 URL 应变化`).not.toBe(before);
      expect(
        await page.evaluate(() => (window as unknown as { __e2eShellToken?: string }).__e2eShellToken),
        `${item.id} 触发了整页刷新（framenavigated ${navBefore} → ${mainNavigations}）`,
      ).toBe("alive");
      await expectShell(page);
    }
  });

  test("[OL-03:tab-active] 左栏与曲库视图 tab 的激活态随点击切换", async ({ page }) => {
    await page.goto("/library");
    await expectShell(page);

    for (const item of RAIL_ITEMS.filter((i) => i.id === "rail-library" || i.id === "rail-settings" || i.id.startsWith("rail-artists") || i.id.startsWith("rail-albums"))) {
      await tid(page, item.id).click();
      await waitUrl(page, item.path, item.query);
      await expect(tid(page, item.id), `${item.id} 应为激活项`).toHaveClass(ON);
    }

    // 曲库内视图 chips：激活态是同一套视觉语言，点谁谁带 on。
    await tid(page, "rail-library").click();
    await expect(tid(page, "viewtab-all")).toHaveClass(ON);
    await tid(page, "viewtab-missing").click();
    await expect(tid(page, "viewtab-missing")).toHaveClass(ON);
    await expect(tid(page, "viewtab-all")).not.toHaveClass(ON);
    await tid(page, "viewtab-no-match").click();
    await expect(tid(page, "viewtab-no-match")).toHaveClass(ON);
    await expect(tid(page, "viewtab-missing")).not.toHaveClass(ON);
  });
});
