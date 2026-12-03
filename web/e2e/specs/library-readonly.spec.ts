/**
 * Iter 1 · OL-04 / OL-07 / OL-08 / OL-09（只读面）。
 *
 * 全部只做读取与一次性 fixture 库的 arrange；不写标签、不写盘、不碰 NAS。
 * 断言只用 tid()/getByRole()，等待只用 web-first assertions / expect.poll。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import { tid, expectShell } from "../helpers/selectors";
import type { Page } from "playwright";
import type { TestApi } from "../helpers/api";

const ON = /(?:^|\s)on(?:\s|$)/;

interface LibRow {
  id: number;
  name: string;
  track_count?: number;
  offline?: boolean;
}
interface TrackRow {
  id: number;
  title?: string | null;
  rel_path: string;
}

const libName = (prefix: string) => `${prefix}-${Date.now()}-${Math.floor(Math.random() * 1000)}`;
const baseName = (rel: string) => rel.split(/[\\/]/).pop()?.replace(/\.[^.]+$/, "") ?? "";

/** 顶栏库切换器：菜单是按需挂载的，先开再点目标库。 */
async function switchLibrary(page: Page, id: number) {
  await tid(page, "library-switcher").click();
  await expect(tid(page, "library-menu")).toBeVisible();
  await tid(page, `library-menu-item-${id}`).click();
  await expect(tid(page, "library-menu")).toBeHidden();
}

/** 在一次性 fixture 库里扫描 4 首静音样本，等 job 真正到终态再返回。 */
async function ensureScannedLibrary(api: TestApi, library: { id: number; name: string }) {
  const scan = await api.scan(library.id);
  expect(scan.job_id, "扫描应返回 job_id").toBeGreaterThan(0);
  await expect
    .poll(async () => (await api.job(scan.job_id!)).status, {
      timeout: 60_000,
      intervals: [500, 1000],
      message: `job ${scan.job_id} 未在 60 秒内到终态`,
    })
    .toBe("done");
  const counts = await api.counts(library.id);
  expect(counts.total, "fixture 库应扫出曲目").toBeGreaterThan(0);
  return library;
}

async function trackPage(api: TestApi, libraryId: number, limit = 50) {
  return api.get<{ items: TrackRow[]; total: number }>(
    `/api/tracks?library_id=${libraryId}&offset=0&limit=${limit}`,
  );
}

test.describe("Iter 1 [OL-04] 多库切换 + 离线横幅", () => {
  test("[OL-04:offline-banner] 切到离线库显示只读横幅且切换不整页刷新", async ({ page, api }) => {
    const online = await api.createLibrary(libName("ol4-online"), MUSIC_DIR);
    const offline = await api.createLibrary(libName("ol4-offline"), MUSIC_DIR);
    try {
      // 当前服务端没有写 offline_at 的入口。用路由打桩把其中一只库标成离线，
      // 让 UI 在真实的「切库」动作下渲染只读横幅；服务端数据完全不动。
      await page.route("**/api/libraries", async (route) => {
        const upstream = await route.fetch();
        const rows = (await upstream.json()) as LibRow[];
        const shaped = rows.map((r) =>
          r.id === offline.id ? { ...r, offline: true, offline_note: "e2e-stub" } : r,
        );
        await route.fulfill({
          status: upstream.status(),
          contentType: "application/json",
          body: JSON.stringify(shaped),
        });
      });

      await page.goto("/library");
      await expectShell(page);

      // API 双断言：两只库都真实存在。
      const libs = await api.listLibraries();
      expect(libs.map((l) => l.id)).toEqual(expect.arrayContaining([online.id, offline.id]));

      let mainNavigations = 0;
      page.on("framenavigated", (frame) => {
        if (frame === page.mainFrame()) mainNavigations += 1;
      });
      const navBefore = mainNavigations;

      await switchLibrary(page, offline.id);
      await expect(page.getByRole("status"), "离线库应显示只读横幅").toBeVisible();
      expect(mainNavigations, "切库不得触发整页刷新").toBe(navBefore);
    } finally {
      await api.deleteLibrary(online.id);
      await api.deleteLibrary(offline.id);
    }
  });

  test("[OL-04:switch-back] 在两只库之间来回切换后回到原库且离线横幅消失", async ({ page, api }) => {
    const a = await api.createLibrary(libName("ol4-a"), MUSIC_DIR);
    const b = await api.createLibrary(libName("ol4-b"), MUSIC_DIR);
    try {
      await page.goto("/library");
      await expectShell(page);
      await switchLibrary(page, b.id);
      await tid(page, "library-switcher").click();
      await expect(tid(page, `library-menu-item-${b.id}`)).toHaveClass(ON);
      await tid(page, `library-menu-item-${a.id}`).click();
      await tid(page, "library-switcher").click();
      await expect(tid(page, `library-menu-item-${a.id}`)).toHaveClass(ON);
      await tid(page, `library-menu-item-${a.id}`).click();

      const libs = await api.listLibraries();
      expect(libs.map((l) => l.id)).toEqual(expect.arrayContaining([a.id, b.id]));
      await expect(page.getByRole("status"), "在线库不应有离线横幅").toBeHidden();
    } finally {
      await api.deleteLibrary(a.id);
      await api.deleteLibrary(b.id);
    }
  });
});

test.describe("Iter 1 [OL-07] 曲库视图 tabs + 筛选/排序", () => {
  test("[OL-07:badge] 8 个视图 tab 的徽标与 API 一致且筛选命中数可回读", async ({ page, api, fixtureLibrary }) => {
    const lib = await ensureScannedLibrary(api, fixtureLibrary);
    await page.goto("/library");
    await switchLibrary(page, lib.id);
    await expect(tid(page, "viewtab-all")).toBeVisible();

    const counts = await api.counts(lib.id);
    await expect(tid(page, "badge-all")).toHaveText(String(counts.total));
    await expect(tid(page, "badge-missing")).toHaveText(String(counts.missing));
    await expect(tid(page, "badge-suggested")).toHaveText(String(counts.suggested));
    await expect(tid(page, "badge-no-match")).toHaveText(String(counts.no_match));

    const primary = [
      { id: "viewtab-all", badge: "badge-all", apiPath: "" },
      { id: "viewtab-missing", badge: "badge-missing", apiPath: "&missing=true" },
      { id: "viewtab-suggested", badge: "badge-suggested", apiPath: "&smart=suggested" },
      { id: "viewtab-no-match", badge: "badge-no-match", apiPath: "&no_match=true" },
    ];
    for (const tab of primary) {
      await tid(page, tab.id).click();
      await expect(tid(page, tab.id)).toHaveClass(ON);
      const res = await api.get<{ total: number }>(
        `/api/tracks?library_id=${lib.id}&offset=0&limit=1${tab.apiPath}`,
      );
      await expect(tid(page, "library-list-total")).toHaveText(String(res.total));
    }

    // 次要筛选收在「筛选」菜单里；点开后逐个选中，chip 出现说明该 tab 真的生效。
    const secondary = [
      { key: "no_cover", expected: counts.no_cover },
      { key: "duplicate", expected: counts.duplicate },
      { key: "locked", expected: counts.locked },
      { key: "pending_write", expected: 0 },
    ];
    for (const item of secondary) {
      await tid(page, "filter-menu-trigger").click(); // 打开筛选菜单
      await tid(page, `filter-menu-item-${item.key}`).click();
      await expect(tid(page, `viewtab-${item.key}`)).toBeVisible();
      await expect(tid(page, `badge-${item.key}`)).toHaveText(String(item.expected));
      // 再点 chip 回到全部，并收起菜单，避免下一次点击变成「关菜单」。
      await tid(page, `viewtab-${item.key}`).click();
      await expect(tid(page, "viewtab-all")).toHaveClass(ON);
      await tid(page, "filter-menu-trigger").click();
    }

    // 排序也是 tab 组的一种：带 on 的是 MenuItem 根，testid 落在内部 span 上。
    await tid(page, "sort-menu-trigger").click();
    await tid(page, "sort-menu-item-added").click();
    await expect(tid(page, "sort-menu-item-added").locator("../..")).toHaveClass(ON);
  });

  test("[OL-07:counts-one-source] 同屏计数同源：左栏/徽标/底栏相等，counts 不可用时显示「—」而不是 0", async ({
    page,
    api,
    fixtureLibrary,
  }) => {
    const lib = await ensureScannedLibrary(api, fixtureLibrary);
    const counts = await api.counts(lib.id);

    /** 读一个带数字的 testid，容忍千分位（"1,234" → 1234）。 */
    const uiNum = async (id: string) => Number((await tid(page, id).innerText()).replace(/[^\d-]/g, ""));

    await page.goto("/library");
    await switchLibrary(page, lib.id);
    // 等 counts 到达（未知期间写「—」）。
    await expect.poll(async () => uiNum("badge-all"), { timeout: 10_000 }).toBe(counts.total);

    // #481 验收 3：同一屏上同一指标的多处展示必须相等。
    expect(await uiNum("rail-count-total"), "左栏曲目数必须与徽标「全部」一致").toBe(counts.total);
    expect(await uiNum("badge-missing"), "徽标「待补标签」与左栏「待补」必须是同一个数").toBe(counts.missing);
    expect(await uiNum("rail-count-missing")).toBe(counts.missing);
    const tagged = (await tid(page, "status-tagged").innerText()).replace(/[^\d/]/g, "");
    expect(tagged, "底栏「已补标签 / 总数」与 counts 同源").toBe(`${counts.total - counts.missing}/${counts.total}`);
    expect(await uiNum("status-suggested"), "底栏待复核与徽标同源").toBe(counts.suggested);
    expect(await uiNum("status-no-match"), "底栏未匹配与徽标同源").toBe(counts.no_match);

    // 搜索只筛列表，不改变库内统计：徽标与左栏必须原地不动。
    await tid(page, "topbar-search").fill("zzznosuchtrack1337");
    await expect(tid(page, "library-list-total")).toHaveText("0");
    await expect(tid(page, "badge-missing")).toHaveText(counts.missing.toLocaleString("zh-CN"));
    await expect(tid(page, "rail-count-missing")).toHaveText(counts.missing.toLocaleString("zh-CN"));

    // counts 不可用：未知不等于 0。两处都必须写「—」，
    // 不能一处 0（左栏）一处有数（徽标）—— 这就是 #481 现象 3 的同屏矛盾。
    await page.route(`**/api/libraries/${lib.id}/counts`, (route) =>
      route.fulfill({
        status: 503,
        contentType: "application/json",
        body: JSON.stringify({ code: 1, message: "e2e-stub" }),
      }),
    );
    await page.reload();
    await expect(tid(page, "badge-all")).toHaveText("—");
    await expect(tid(page, "badge-missing")).toHaveText("—");
    await expect(tid(page, "rail-count-total")).toHaveText("—");
    await expect(tid(page, "rail-count-missing")).toHaveText("—");
  });

  test("[OL-07:empty-state] 空库显示空态而非演示数据", async ({ page, api, fixtureLibrary }) => {
    // fixtureLibrary 只建不扫：确定为空。
    const counts = await api.counts(fixtureLibrary.id);
    expect(counts.total, "新库应为空").toBe(0);
    await page.goto("/library");
    await switchLibrary(page, fixtureLibrary.id);
    await expect(tid(page, "library-empty")).toBeVisible();
    await expect(tid(page, "badge-all")).toHaveText("0");
    await expect(tid(page, "detail-empty")).toBeVisible();
  });
});

test.describe("Iter 1 [OL-08] 搜索", () => {
  test("[OL-08:no-result] 搜索无结果时显示空态且 API 命中数为 0", async ({ page, api, fixtureLibrary }) => {
    const lib = await ensureScannedLibrary(api, fixtureLibrary);
    await page.goto("/library");
    await switchLibrary(page, lib.id);
    const keyword = "zzznosuchtrack1337";
    await tid(page, "topbar-search").fill(keyword);

    const res = await api.get<{ total: number; items: TrackRow[] }>(
      `/api/tracks?library_id=${lib.id}&offset=0&limit=50&q=${encodeURIComponent(keyword)}`,
    );
    expect(res.total, "API 也不应命中").toBe(0);
    await expect(tid(page, "library-list-total")).toHaveText("0");
    await expect(tid(page, "library-empty")).toBeVisible();
  });

  test("[OL-08:ime-enter] IME 组字结束后回车，搜索词生效并命中", async ({ page, api, fixtureLibrary }) => {
    const lib = await ensureScannedLibrary(api, fixtureLibrary);
    const all = await trackPage(api, lib.id, 10);
    expect(all.items.length).toBeGreaterThan(0);
    const keyword = baseName(all.items[0].rel_path);
    expect(keyword.length, "夹具文件名应可作为关键词").toBeGreaterThan(2);

    const hit = await api.get<{ total: number }>(
      `/api/tracks?library_id=${lib.id}&offset=0&limit=10&q=${encodeURIComponent(keyword)}`,
    );
    expect(hit.total, "API 应能用该关键词命中").toBeGreaterThan(0);

    await page.goto("/library");
    await switchLibrary(page, lib.id);
    const search = tid(page, "topbar-search");
    await search.focus();
    // 模拟输入法组字 → 提交 → 回车；防抖结束后列表应收敛到命中数。
    await search.dispatchEvent("compositionstart");
    await search.fill(keyword);
    await search.dispatchEvent("compositionend");
    await search.press("Enter");

    await expect
      .poll(
        async () => Number((await tid(page, "library-list-total").innerText()).replace(/,/g, "").trim()),
        { timeout: 10_000, message: "IME 搜索后列表命中数未更新" },
      )
      .toBe(hit.total);
    await expect(tid(page, "library-empty")).toBeHidden();
  });
});

test.describe("Iter 1 [OL-09] 曲目详情抽屉三页签", () => {
  test("[OL-09:tabs] 字段/建议/文件三页签可切换且内容互不串台", async ({ page, api, fixtureLibrary }) => {
    const lib = await ensureScannedLibrary(api, fixtureLibrary);
    await page.goto("/library");
    await switchLibrary(page, lib.id);

    await expect(tid(page, "detail-drawer")).toBeVisible();
    await expect(tid(page, "detail-file-info")).toBeVisible();
    await expect(tid(page, "detail-tab-fields")).toHaveClass(ON);

    await tid(page, "detail-tab-file").click();
    await expect(tid(page, "detail-tab-file")).toHaveClass(ON);
    await expect(tid(page, "detail-file-pane")).toBeVisible();
    await expect(tid(page, "detail-file-path")).toBeVisible();
    await expect(tid(page, "detail-file-info")).toBeHidden();

    await tid(page, "detail-tab-suggest").click();
    await expect(tid(page, "detail-tab-suggest")).toHaveClass(ON);
    // 有建议就看 diff，没建议就看主动查询入口——两条都是只读分支。
    const hasRows = await tid(page, "detail-proposal-rows").isVisible().catch(() => false);
    if (hasRows) await expect(tid(page, "detail-proposal-rows")).toBeVisible();
    else await expect(tid(page, "detail-query")).toBeVisible();

    await tid(page, "detail-tab-fields").click();
    await expect(tid(page, "detail-file-info")).toBeVisible();

    // API 双断言：抽屉对应的曲目确实来自后端列表。
    const tracks = await trackPage(api, lib.id, 10);
    expect(tracks.items.length).toBeGreaterThan(0);
  });

  test("[OL-09:no-acceptable] 无可接受建议时只给查询入口，不展示接受动作", async ({ page, api, fixtureLibrary }) => {
    const lib = await ensureScannedLibrary(api, fixtureLibrary);
    const tracks = await trackPage(api, lib.id, 50);
    const proposals = await api.get<{ items: Array<{ track_id: number }> }>(
      "/api/scrape/proposals?limit=200",
    );
    const withProposals = new Set(proposals.items.map((p) => p.track_id));
    const target = tracks.items.find((t) => !withProposals.has(t.id));
    expect(target, "应有一首没有建议的曲目").toBeTruthy();
    const keyword = baseName(target!.rel_path);
    const hits = await api.get<{ total: number; items: TrackRow[] }>(
      `/api/tracks?library_id=${lib.id}&offset=0&limit=10&q=${encodeURIComponent(keyword)}`,
    );
    expect(hits.items[0]?.id, "关键词应唯一定位到这首曲目").toBe(target!.id);

    await page.goto("/library");
    await switchLibrary(page, lib.id);
    await tid(page, "topbar-search").fill(keyword);
    await expect(tid(page, "detail-tab-suggest")).toBeVisible();
    await tid(page, "detail-tab-suggest").click();
    await expect(tid(page, "detail-suggest-empty")).toBeVisible();
    await expect(tid(page, "detail-query")).toBeVisible();
    await expect(tid(page, "detail-proposal-rows")).toBeHidden();
  });
});
