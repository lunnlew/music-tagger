/**
 * 错误态（#495）：接口失败不得伪装成空态 / 0 计数。
 *
 * 断言的全是用户看得见的结果：
 *   - 请求失败 → 出现错误态，且空态与「共 0 首」那句不出现；
 *   - 错误态带可操作出口（重试 / 查看日志 / 去登录）；
 *   - 重试真的能恢复（把打桩撤掉再点一次，数据就回来）。
 *
 * 打桩只用 page.route，服务端数据一行不动。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import { tid, expectShell } from "../helpers/selectors";
import type { Page } from "playwright";
import type { TestApi } from "../helpers/api";

const libName = (prefix: string) => `${prefix}-${Date.now()}-${Math.floor(Math.random() * 1000)}`;

/** 顶栏库切换器：菜单按需挂载，先开再点目标库。 */
async function switchLibrary(page: Page, id: number) {
  await tid(page, "library-switcher").click();
  await expect(tid(page, "library-menu")).toBeVisible();
  await tid(page, `library-menu-item-${id}`).click();
  await expect(tid(page, "library-menu")).toBeHidden();
}

/** 扫一个一次性 fixture 库，等 job 到终态。返回库 id。 */
async function scannedLibrary(api: TestApi, baseDir = MUSIC_DIR) {
  const name = libName("err");
  const lib = await api.createLibrary(name, baseDir);
  const scan = await api.scan(lib.id);
  expect(scan.job_id, "扫描应返回 job_id").toBeGreaterThan(0);
  await expect
    .poll(async () => (await api.job(scan.job_id!)).status, {
      timeout: 60_000,
      intervals: [500, 1000],
      message: `job ${scan.job_id} 未在 60 秒内到终态`,
    })
    .toBe("done");
  return lib.id;
}

const serverError = (route: import("playwright").Route) =>
  route.fulfill({
    status: 500,
    contentType: "application/json",
    body: JSON.stringify({ code: 1, message: "e2e-stub" }),
  });

test.describe("Iter 1 [OL-32] 接口失败的可见结果", () => {
  test("[OL-32:list-500] 列表 500 显示错误态与重试，恢复后表格回来", async ({ page, api }) => {
    const libId = await scannedLibrary(api);
    try {
      const tracksPattern = "**/api/tracks*";
      await page.route(tracksPattern, serverError);

      await page.goto("/library");
      await expectShell(page);
      await switchLibrary(page, libId);

      // 先钉住「谎报」这一面：失败时页面上不许出现「共 0 首」那句子
      // （base 上它就在这儿，写着 0 —— 用户读到的就是「库里没有曲目」）。
      await expect(tid(page, "library-list-total")).toBeHidden();
      await expect(tid(page, "library-empty")).toBeHidden();
      // 失败 → 错误态，带重试出口
      await expect(tid(page, "library-error")).toBeVisible();
      await expect(tid(page, "library-error-retry")).toBeVisible();

      // 撤掉打桩再点重试：数据必须回来，且错误态退场
      await page.unroute(tracksPattern);
      await tid(page, "library-error-retry").click();
      await expect(tid(page, "library-error")).toBeHidden();
      await expect(tid(page, "track-row").first()).toBeVisible();
      await expect(tid(page, "library-list-total")).toBeVisible();
    } finally {
      await page.unroute("**/api/tracks*").catch(() => {});
      await api.deleteLibrary(libId);
    }
  });

  test("[OL-32:stats-503] 统计 503 时给可重试提示，计数写「—」而不是 0", async ({ page, api }) => {
    const libId = await scannedLibrary(api);
    try {
      const countsPattern = `**/api/libraries/${libId}/counts`;
      await page.route(countsPattern, serverError);

      await page.goto("/library");
      await expectShell(page);
      await switchLibrary(page, libId);

      await expect(tid(page, "library-stats-error")).toBeVisible();
      // 未知不等于 0
      await expect(tid(page, "badge-all")).toHaveText("—");
      await expect(tid(page, "badge-missing")).toHaveText("—");

      // 恢复后徽标回到真实数字
      const counts = await api.counts(libId);
      await page.unroute(countsPattern);
      await tid(page, "library-stats-retry").click();
      await expect(tid(page, "library-stats-error")).toBeHidden();
      await expect(tid(page, "badge-all")).toHaveText(counts.total.toLocaleString("zh-CN"));
    } finally {
      await page.unroute(`**/api/libraries/${libId}/counts`).catch(() => {});
      await api.deleteLibrary(libId);
    }
  });

  test("[OL-32:encoding-500] 编码体检 500 显示错误态，不谎报「0 个字段 / 没有编码问题」", async ({ page, api }) => {
    const libId = await scannedLibrary(api);
    try {
      const scanPattern = "**/api/encoding/scan*";
      await page.route(scanPattern, serverError);

      await page.goto("/encoding");
      await expectShell(page);

      // 先钉住「谎报」这一面：体检失败时标题不能是「0 个字段疑似编码错误」
      // （base 上它就是这么写的，用户读到的结论是「这个库没毛病」）。
      // 用 h1 的语义 role 取，不靠文案选择器 —— 文案是断言值，不是 locator。
      await expect(page.getByRole("heading", { level: 1 })).toHaveText(/编码体检失败/);
      await expect(tid(page, "encoding-empty")).toBeHidden();
      await expect(tid(page, "encoding-error")).toBeVisible();
      await expect(tid(page, "encoding-error-retry")).toBeVisible();
      // 数字一律「—」：体检没跑成时不能显示 0
      await expect(tid(page, "encoding-total")).toHaveText("—");
      await expect(tid(page, "encoding-repairable")).toHaveText("—");

      // 恢复后错误态退场、数字回到真实值（fixture 里没有乱码，所以是 0）
      await page.unroute(scanPattern);
      await tid(page, "encoding-error-retry").click();
      await expect(tid(page, "encoding-error")).toBeHidden();
      await expect(tid(page, "encoding-total")).toHaveText("0");
    } finally {
      await page.unroute("**/api/encoding/scan*").catch(() => {});
      await api.deleteLibrary(libId);
    }
  });
});
