/**
 * #485（维护者裁决：选项 A「抽屉整屏化 + 顶栏让位 + 曲库 main 可滚动」）
 *
 * 390×844 下三屏验收：
 *   library —— 曲库主区不再被常驻详情抽屉压成 0 宽，列表可见、可打开详情
 *   track   —— 顶栏/底栏不遮挡内容
 *   review  —— 选中建议时抽屉**整屏**（原来只占 320px 且压在主区上）
 *
 * 判据只用 testid/role + 真实几何量（boundingBox / scrollWidth）与用户动作
 * （点曲目标题进详情、J 选中看抽屉）；不读源码文本、不断言 CSS 规则形状（testing.md §1）。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import { tid, expectShell } from "../helpers/selectors";
import type { TestApi } from "../helpers/api";
import type { Page } from "playwright/test";

const V390 = { width: 390, height: 844 };

/** 复核队列的一行（形状与 /api/scrape/proposals 一致，见 review-keyboard.spec.ts）。 */
const proposal = (trackId: number, from: string, to: string) => ({
  track_id: trackId,
  score: 50,
  margin: 5,
  ambiguous: false,
  top_score: 55,
  second_score: 50,
  risk: 30,
  priority: "P2",
  album_key: null,
  reason: null,
  current: { title: from, artist: "E2E Artist", album: "E2E Album" },
  proposals: [{ field: "title", from, to, source: "MusicBrainz", script_only: false }],
});

/** 390 宽 + 把当前库指到 libId（给了才指），再打开 path。 */
async function openAt390(page: Page, path: string, libId?: number) {
  await page.setViewportSize(V390);
  if (libId !== undefined) {
    await page.addInitScript((id) => localStorage.setItem("mt.library", String(id)), libId);
  }
  await page.goto(path);
  await expectShell(page);
  expect(page.viewportSize()?.width, "setViewportSize 未生效").toBe(390);
}

/** 横向越界量（documentElement.scrollWidth - innerWidth），390 下必须 ≤1px。 */
function horizontalOverflow(page: Page): Promise<number> {
  return page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
}

/** 一次性库 + 扫描，返回第一首曲目 id（用完由调用方删库）。 */
async function scannedLibrary(api: TestApi) {
  const name = `e2e-390-${Date.now()}-${Math.floor(Math.random() * 1000)}`;
  const lib = await api.createLibrary(name, MUSIC_DIR);
  try {
    const scan = await api.scan(lib.id);
    expect(scan.job_id, "扫描应返回 job_id").toBeTruthy();
    await expect
      .poll(async () => (await api.job(scan.job_id!)).status, {
        timeout: 60_000,
        intervals: [300, 600, 1000],
      })
      .toBe("done");
    const list = await api.get<{ items: Array<{ id: number }>; total: number }>(
      `/api/tracks?library_id=${lib.id}&limit=10`,
    );
    expect(list.total, "一次性库应有夹具曲目").toBeGreaterThan(0);
    return { lib, trackId: list.items[0].id };
  } catch (e) {
    await api.deleteLibrary(lib.id);
    throw e;
  }
}

test.describe("#485 手机 390 布局 [OL-34]", () => {
  test("[OL-34:library-390] 曲库主区不再被常驻抽屉压成 0 宽，列表可见且能打开详情", async ({
    page,
    api,
  }) => {
    const { lib, trackId } = await scannedLibrary(api);
    try {
      await openAt390(page, "/library", lib.id);

      // 1) 原症状是「列表区 0 像素可见」：几何上还在、但被抽屉整块盖住。
      //    所以这里量的是**命中点归属**——行中心落到的元素必须属于这一行。
      //    （原布局：左栏 224px + 主区 166px，主区又被 padding-right:320px 挤成 0 宽，
      //      抽屉 position:fixed 从 x≈70 起压住整块列表。）
      const row = tid(page, "track-row").first();
      await expect(row, "曲目列表首行应存在").toHaveCount(1);
      const hitsRow = await row.evaluate((el) => {
        const r = el.getBoundingClientRect();
        if (r.width <= 0 || r.height <= 0) return false;
        const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
        return hit !== null && (el === hit || el.contains(hit) || hit.contains(el));
      });
      expect(hitsRow, "曲目行中心点应落到行本身（不是被抽屉盖住：#485 的 0 像素可见）").toBe(true);

      // 2) 曲库页那个「常驻第一首详情」的抽屉必须收起，否则它永远盖住列表。
      await expect(page.locator("aside.drawer"), "曲库页的常驻详情抽屉在手机上应收起").toBeHidden();

      // 3) 每行要有可用宽度（不被裁成一条缝）
      const rowBox = await row.boundingBox();
      expect(rowBox!.width, "曲目行应有可用宽度").toBeGreaterThanOrEqual(200);

      // 3b) 顶栏/左栏/底栏各自都要占满 390。
      //     防的是「只改模板列数、没复位 grid-column」：.shell-main 在 shell.css 里是
      //     grid-column:2，会多出一条 0px 宽的隐式第 2 列，顶栏/底栏（grid-column:1/-1）
      //     跟着被压成一条缝（实测 156px / 1px / 32px），而文档级 scrollWidth 看不出来
      //     —— .app-shell 是 overflow:hidden。
      const topbarBox = await tid(page, "topbar").boundingBox();
      const railBox = await page.locator(".shell-rail").boundingBox();
      const statusbarBox = await page.locator(".shell-statusbar").boundingBox();
      expect(topbarBox, "顶栏应有 boundingBox").not.toBeNull();
      expect(railBox, "左栏应有 boundingBox").not.toBeNull();
      expect(statusbarBox, "底栏应有 boundingBox").not.toBeNull();
      expect(topbarBox!.width, "390 下顶栏应占满整屏（不被挤成一条缝）").toBeGreaterThanOrEqual(385);
      expect(railBox!.width, "390 下左栏（横滑导航条）应占满整屏").toBeGreaterThanOrEqual(385);
      expect(statusbarBox!.width, "390 下底栏应占满整屏").toBeGreaterThanOrEqual(385);

      // 3c) 顶栏让位：库切换不能压到通知铃铛，铃铛也不能顶出视口。
      //     #485 的原现象就是「顶栏库名与通知徽标重叠 28px」。
      //     量的是**真正的控件** button[data-testid=library-switcher]：
      //     .lib-menu-wrap 会被 flex 压成 23px，而按钮按内容画 164px —— 量外框会假绿。
      const swBox = await tid(page, "library-switcher").boundingBox();
      const bellBox = await page.locator(".ntf-wrap").boundingBox();
      expect(swBox, "库切换应有 boundingBox").not.toBeNull();
      expect(bellBox, "通知铃铛应有 boundingBox").not.toBeNull();
      expect(
        swBox!.x + swBox!.width,
        "库切换控件不得压到通知铃铛（#485 的「重叠 28px」）",
      ).toBeLessThanOrEqual(bellBox!.x + 1);
      expect(bellBox!.x + bellBox!.width, "通知铃铛不得顶出视口").toBeLessThanOrEqual(391);

      // 4) 无横向越界（顶栏库名 / 左栏不再顶出屏幕）
      expect(await horizontalOverflow(page), "390 下曲库页不应有横向越界").toBeLessThanOrEqual(1);

      // 5) 打开详情：点曲目标题进 /track/:id —— 抽屉收起后这是手机上的详情入口
      await row.locator(".title").click();
      await expect(page, "点曲目标题应进入单曲页").toHaveURL(new RegExp(`/track/${trackId}`));
    } finally {
      await api.deleteLibrary(lib.id);
    }
  });

  test("[OL-34:track-390] 单曲页在 390 下顶栏/底栏不遮挡内容", async ({ page, api }) => {
    const { lib, trackId } = await scannedLibrary(api);
    try {
      await openAt390(page, `/track/${trackId}`, lib.id);

      const h1 = page.locator("h1").first();
      await expect(h1, "单曲页应渲染 h1").toBeVisible();

      const topbar = await tid(page, "topbar").boundingBox();
      const main = await page.locator(".shell-main").boundingBox();
      expect(main, "主区应有 boundingBox").not.toBeNull();
      expect(
        main!.y,
        "主区顶边不应落进顶栏（顶栏 52px 会盖住内容）",
      ).toBeGreaterThanOrEqual(topbar!.y + topbar!.height - 1);

      const statusbar = page.locator(".shell-statusbar");
      if ((await statusbar.count()) > 0) {
        const sb = await statusbar.boundingBox();
        expect(
          main!.y + main!.height,
          "主区底边不应越过底栏（底栏会盖住最后一屏内容）",
        ).toBeLessThanOrEqual(sb!.y + 1);
      }

      expect(await horizontalOverflow(page), "390 下单曲页不应有横向越界").toBeLessThanOrEqual(1);
    } finally {
      await api.deleteLibrary(lib.id);
    }
  });

  test("[OL-34:review-390] 复核页在 390 下抽屉整屏化，不再只占 320px 压在主区上", async ({
    page,
  }) => {
    // 队列数据打桩：本机没有外部源，真实 proposals 要靠 MB 源才会生成（同 review-keyboard.spec.ts）
    await page.route("**/api/scrape/proposals*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: [proposal(901, "Old One", "New One")],
          total: 1,
          limit: 500,
          offset: 0,
          has_more: false,
        }),
      }),
    );

    await openAt390(page, "/review");

    // 进页面时没有选中项：抽屉不渲染，队列主区应占满 390
    await expect(tid(page, "review-drawer"), "初始不应有选中项").toHaveCount(0);
    const main = await page.locator(".shell-main").boundingBox();
    expect(main, "主区应有 boundingBox").not.toBeNull();
    expect(main!.width, "复核队列主区应占满 390（不再为抽屉留 320px）").toBeGreaterThanOrEqual(300);

    // J 选中第一条 → 抽屉出现
    await page.keyboard.press("j");
    await expect(tid(page, "review-drawer"), "J 应选中第一条并出现抽屉").toBeVisible();

    const drawer = page.locator("aside.drawer");
    const db = await drawer.boundingBox();
    expect(db, "抽屉应有 boundingBox").not.toBeNull();
    expect(db!.x, "抽屉应从最左边开始（整屏，不再从 70px 处起）").toBeLessThanOrEqual(1);
    expect(db!.width, "抽屉应撑满 390 宽（整屏化）").toBeGreaterThanOrEqual(385);

    expect(await horizontalOverflow(page), "抽屉打开后也不应有横向越界").toBeLessThanOrEqual(1);
  });
});
