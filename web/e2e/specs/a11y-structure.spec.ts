/**
 * #486 验收 2 / 3：字号下限 12px、每屏一个 h1、document.title 随路由变化。
 *
 * 断言的是浏览器里的**计算值与 DOM**，不读源码：
 *   (a) 每屏恰好 1 个 <h1>，且文本非空；
 *   (b) document.title = `<页面名> · 音橱 Music Shelf`（设计稿 title 格式），
 *       非空、含页面名，且各路由互不相同；
 *   (c) 主区里抽样的可见文本元素，getComputedStyle().fontSize 全部 ≥ 12px。
 *
 * 静态声明（含还没被页面用到的组件）由 scripts/check-font-floor.mjs 在 build 前兜住；
 * 这里验证的是用户实际看到的那一屏。
 */
import { test, expect } from "../fixtures";
import { tid, expectShell } from "../helpers/selectors";

const BRAND = "音橱 Music Shelf";

const ROUTES: Array<{ path: string; name: string }> = [
  { path: "/library", name: "曲库" },
  { path: "/jobs", name: "任务中心" },
  { path: "/review", name: "复核" },
  { path: "/organize", name: "整理归档" },
  { path: "/history", name: "历史版本" },
  { path: "/import", name: "导入" },
  { path: "/export", name: "导出" },
  { path: "/trash", name: "回收区" },
  { path: "/gaps", name: "缺口" },
  { path: "/settings", name: "通用设置" },
  { path: "/settings-sources", name: "数据源设置" },
  { path: "/settings-library", name: "库与根" },
  { path: "/logs", name: "日志" },
  { path: "/match", name: "匹配" },
];

/** 主区里抽样的可见文本元素（前 40 个），返回字号 <12 的违规项。 */
async function sampleVisibleFontSizes(page: import("playwright").Page) {
  return page.evaluate(() => {
    const root = document.querySelector("main") ?? document.body;
    const nodes = Array.from(root.querySelectorAll<HTMLElement>("*"));
    const picked: HTMLElement[] = [];
    for (const el of nodes) {
      if (el.closest("svg")) continue;
      if (el.classList.contains("visually-hidden")) continue;
      const directText = Array.from(el.childNodes).some(
        (n) => n.nodeType === Node.TEXT_NODE && (n.textContent ?? "").trim().length > 0,
      );
      if (!directText) continue;
      const r = el.getBoundingClientRect();
      if (r.width === 0 || r.height === 0) continue;
      const cs = getComputedStyle(el);
      if (cs.display === "none" || cs.visibility === "hidden") continue;
      picked.push(el);
      if (picked.length >= 40) break;
    }
    const bad = picked
      .map((el) => {
        const size = getComputedStyle(el).fontSize;
        return {
          tag: el.tagName.toLowerCase(),
          cls: typeof el.className === "string" ? el.className.slice(0, 60) : "",
          text: (el.textContent ?? "").trim().slice(0, 40),
          size,
          px: parseFloat(size),
        };
      })
      .filter((x) => !(x.px >= 12));
    return { sampled: picked.length, bad };
  });
}

test.describe("#486 [OL-33] 字号下限与每屏标题", () => {
  test("[OL-33:all-screens] 14 条主要路由：唯一 h1 / 标题随路由 / 字号 ≥12px", async ({
    page,
  }) => {
    const titles: Array<{ path: string; title: string }> = [];

    for (const route of ROUTES) {
      await page.goto(route.path);
      await expectShell(page);

      // (a) 恰好一个 h1，且文本非空
      const h1 = page.locator("h1");
      await expect(h1, `${route.path} 应恰好有 1 个 h1`).toHaveCount(1);
      const h1Text = (await h1.first().innerText()).trim();
      expect(h1Text, `${route.path} 的 h1 文本不能为空`).not.toBe("");

      // (b) document.title：设计稿格式、含页面名、非空
      const expected = `${route.name} · ${BRAND}`;
      await expect(page, `${route.path} 的 document.title`).toHaveTitle(expected);
      const title = await page.title();
      expect(title.trim(), `${route.path} 的 title 不能为空`).not.toBe("");
      expect(title, `${route.path} 的 title 应包含页面名「${route.name}」`).toContain(route.name);
      titles.push({ path: route.path, title });

      // (c) 抽样可见文本元素的计算字号 ≥ 12px
      const sampled = await sampleVisibleFontSizes(page);
      expect(sampled.sampled, `${route.path} 应至少抽到 1 个可见文本元素`).toBeGreaterThan(0);
      expect(sampled.bad, `${route.path} 存在小于 12px 的可见文字`).toEqual([]);
    }

    // (b) 不同路由的标题不同
    const unique = new Set(titles.map((t) => t.title));
    expect(
      unique.size,
      `不同路由的 document.title 应互不相同：${titles.map((t) => `${t.path}=${t.title}`).join(" / ")}`,
    ).toBe(titles.length);
  });

  test("[OL-33:dynamic-track] /track/:id 也有唯一 h1 与对应 title", async ({ page, api, fixtureLibrary }) => {
    // 用真实曲目 id：扫描 fixture 库（与其它 spec 同一套夹具）
    const scan = await api.scan(fixtureLibrary.id);
    expect(scan.job_id, "扫描应返回 job_id").toBeGreaterThan(0);
    await expect
      .poll(async () => (await api.job(scan.job_id!)).status, { timeout: 60_000, intervals: [500, 1000] })
      .toBe("done");
    const tracks = await api.get<{ items: Array<{ id: number }> }>(
      `/api/tracks?library_id=${fixtureLibrary.id}&offset=0&limit=1`,
    );
    const trackId = tracks.items[0]?.id;
    expect(trackId, "fixture 库扫描后应有曲目").toBeTruthy();

    await page.goto(`/track/${trackId}`);
    await expectShell(page);
    await expect(tid(page, "app-shell")).toBeVisible();
    await expect(page.locator("h1"), "/track/:id 应恰好有 1 个 h1").toHaveCount(1);
    await expect(page).toHaveTitle(`编辑曲目 · ${BRAND}`);
    expect((await page.locator("h1").first().innerText()).trim()).not.toBe("");
  });
});
