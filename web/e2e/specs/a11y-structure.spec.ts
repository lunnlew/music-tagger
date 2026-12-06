/**
 * #486 验收 2 / 3：字号下限 12px、每屏一个 h1、document.title 随路由变化。
 *
 * 断言的是浏览器里的**计算值与 DOM**，不读源码：
 *   (a) 每屏恰好 1 个 <h1>，且文本非空；
 *   (b) document.title = `<页面名> · 音橱 Music Shelf`（设计稿 title 格式），
 *       非空、含页面名，且各路由互不相同；
 *   (c) 主区里**全量**可见文本元素（不只前 40 个），getComputedStyle().fontSize 全部 ≥ 12px。
 *
 * 路由清单**不再手抄**（#538 残余 2）：由 `e2e/fixtures/routes.ts` 从 `src/routes.tsx` 派生，
 * 路由表加一条这里自动多测一条。别名（`/`、`/locks`、`/import/map`）按其 `redirectTo` 解析后断言。
 * 未登录页 `/login` 用匿名上下文单独覆盖。
 *
 * 客户端导航也在这里钉住（#538 残余 1）：从 `/library` 点左栏切到各页，**不 reload**，
 * 断言 document.title 跟随。只用整页 `page.goto()` 时，把 `DocumentTitle` 的依赖换成 `[]`
 * 仍会全绿——那条缺口就是这样漏掉的。
 *
 * 静态声明（含还没被页面用到的组件）由 scripts/check-font-floor.mjs 在 build 前兜住；
 * 这里验证的是用户实际看到的那一屏。
 */
import { test, expect } from "../fixtures";
import { tid, expectShell } from "../helpers/selectors";
import { concretePath, templateFor } from "../fixtures/routes";
import { routes } from "../../src/routes";
import type { TestApi } from "../helpers/api";

const BRAND = "音橱 Music Shelf";

/** 库里真实存在的曲目 id；空库回 1（合法深链，页面给空态），不阻断其余路由。 */
async function realTrackId(api: TestApi): Promise<number> {
  const libraries = await api.listLibraries();
  for (const lib of libraries) {
    const page = await api.get<{ items: Array<{ id: number }> }>(
      `/api/tracks?library_id=${lib.id}&limit=1`,
    );
    if (page.items?.length) return page.items[0].id;
  }
  return 1;
}

/**
 * 路由表全量 → 待访问清单（跳过未登录页）。
 *
 * 别名解析到目的地后再访问：`/` `/locks` `/import/map` 都会重定向，直接 `goto` 也能到，
 * 但那样断言的是重定向后的页面，看不出「别名目标写错」。目的地由路由表 `redirectTo` 决定，
 * 断言的是**落点那一屏**，与 `auth-routes.spec.ts` 的别名用例互补。
 */
function pageNameOf(path: string): string | undefined {
  return routes.find((x) => x.path === (templateFor(path) ?? path))?.name;
}

function auditableRoutes(trackId: number, libraryId = 0) {
  return routes
    .filter((r) => r.path !== "/login")
    .map((r) => {
      const target = r.status === "alias" && r.redirectTo ? r.redirectTo : r.path;
      return {
        // 声明的路径（未解析），用于报错时指出是哪一条
        declared: r.path,
        // 真正要访问的 URL（别名已解析到目的地，含查询串）
        url: concretePath(target.split("?")[0], trackId, libraryId),
        query: target.includes("?") ? target.split("?")[1] : "",
        // document.title 的页面名取**目的地**的：别名页渲染的是目的地那一屏。
        // `/duplicates` 这类「有真实页面、但深链会补查询串」的路径，`templateFor` 拿到的是
        // 模板本身，页面名仍取自己那条；只有真正的 alias 才换成 redirectTo 的页面名。
        name: r.status === "alias" ? (pageNameOf(target.split("?")[0]) ?? r.name) : r.name,
      };
    });
}

/**
 * 全量采样：**整个 `body`** 里每一个可见、带直接文本的元素，返回字号 <12px 的违规项。
 *
 * 两处都是 #538 残余 4 的实质缺口，验证会话实测确认过：
 *   - 根从 `main` 改成 `body`：抽屉（`<aside class="drawer">`）、`DialogHost` 对话框、
 *     状态栏都画在 `main` **之外**。`/library` 实测 body 内 153 个候选，`main` 内只有 38 个
 *     —— 只查 `main` 等于漏掉四分之三。
 *   - 不设上限：旧实现只取前 40 个，`/library` 有 153 个，漏掉 113 个。
 */
async function sampleVisibleFontSizes(page: import("playwright").Page) {
  return page.evaluate(() => {
    const nodes = Array.from(document.body.querySelectorAll<HTMLElement>("*"));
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

/** 一屏的完整结构断言：唯一 h1、非空、title 正确、字号全量合规。 */
async function assertScreen(
  page: import("playwright").Page,
  label: string,
  expectedTitle: string,
) {
  const h1 = page.locator("h1");
  await expect(h1, `${label} 应恰好有 1 个 h1`).toHaveCount(1);
  const h1Text = (await h1.first().innerText()).trim();
  expect(h1Text, `${label} 的 h1 文本不能为空`).not.toBe("");

  await expect(page, `${label} 的 document.title`).toHaveTitle(expectedTitle);
  const title = await page.title();
  expect(title.trim(), `${label} 的 title 不能为空`).not.toBe("");

  const sampled = await sampleVisibleFontSizes(page);
  expect(sampled.sampled, `${label} 应至少抽到 1 个可见文本元素`).toBeGreaterThan(0);
  expect(sampled.bad, `${label} 存在小于 12px 的可见文字`).toEqual([]);
}

test.describe("#486 [OL-33] 字号下限与每屏标题", () => {
  test("[OL-33:all-screens] 路由表全量路由：唯一 h1 / 标题随路由 / 字号 ≥12px", async ({
    page,
    api,
  }) => {
    const paths = auditableRoutes(await realTrackId(api));
    expect(paths.length, "路由表不应为空（至少要覆盖全部真实页面）").toBeGreaterThan(14);

    const titles: Array<{ url: string; title: string; name: string }> = [];

    for (const route of paths) {
      const url = route.query ? `${route.url}?${route.query}` : route.url;
      await page.goto(url);
      await expectShell(page);

      const expected = `${route.name} · ${BRAND}`;
      await assertScreen(page, `${route.declared} → ${url}`, expected);
      titles.push({ url, title: await page.title(), name: route.name });
    }

    /*
     * 标题唯一性按**页面名**分组比较，而不是简单去重全表。
     *
     * 别名（`/`、`/locks`、`/import/map`）解析后落到的就是目的页，标题必然与其目的页相同；
     * `/library` 的 `?view=artists|albums|folders` 变体也只是同一页的不同视图（本清单不含它们）。
     * 所以「不同页面名 ⇒ 标题必须不同」才是真断言：它抓的是「两个页共用同一个 title」
     * 或「title 退化成裸品牌名」。上一版写成 `distinct.size > 1` 太弱，等于没断言。
     */
    const byName = new Map<string, Set<string>>();
    for (const t of titles) {
      if (!byName.has(t.name)) byName.set(t.name, new Set());
      byName.get(t.name)!.add(t.title);
    }
    // 1) 每个页面名的所有落点，标题必须完全一致（同一页不许出现两个标题）
    for (const [name, set] of byName) {
      expect(
        [...set],
        `页面「${name}」的不同落点出现了不同标题：${[...set].join(" / ")}`,
      ).toHaveLength(1);
    }
    // 2) 不同页面名的标题必须互不相同
    const titleOfName = new Map([...byName].map(([n, s]) => [n, [...s][0]]));
    const inversed = new Map<string, string[]>();
    for (const [name, title] of titleOfName) {
      if (!inversed.has(title)) inversed.set(title, []);
      inversed.get(title)!.push(name);
    }
    const collisions = [...inversed].filter(([, names]) => names.length > 1);
    expect(
      collisions,
      `不同页面共用了同一个 document.title：${collisions.map(([t, n]) => `${t} ← ${n.join(",")}`).join(" | ")}`,
    ).toEqual([]);
    // 3) 覆盖率兜底：清单真的走到了路由表里的每一条（别名也都在）
    expect(titles.length, "应覆盖路由表全量（含别名）").toBe(paths.length);
  });

  test("[OL-33:login] 未登录页 /login 也有唯一 h1 与对应 title", async ({ anonymousPage }) => {
    await anonymousPage.goto("/login");
    await assertScreen(anonymousPage, "/login", `登录 · ${BRAND}`);
  });

  /**
   * #538 残余 1：客户端导航下的 document.title。
   *
   * 整页 `page.goto()` 会重新执行 effect，把依赖改成 `[]` 照样绿——这就是缺口。
   * 这里点左栏切页，**不 reload**（用 window 标记证明没整页刷新），断言 title 跟随。
   */
  test("[OL-33:client-nav-title] 点左栏切页不整页刷新，document.title 跟随变化", async ({ page }) => {
    const RAIL_STEPS = [
      { id: "rail-jobs", path: "/jobs", name: "任务中心" },
      { id: "rail-review", path: "/review", name: "复核" },
      { id: "rail-import", path: "/import", name: "导入" },
      { id: "rail-gaps", path: "/gaps", name: "缺口" },
      { id: "rail-library", path: "/library", name: "曲库" },
    ];

    await page.goto("/library");
    await expectShell(page);
    await expect(page).toHaveTitle(`曲库 · ${BRAND}`);

    await page.evaluate(() => {
      (window as unknown as { __e2eTitleToken?: string }).__e2eTitleToken = "alive";
    });

    for (const step of RAIL_STEPS) {
      await tid(page, step.id).click();
      await expect
        .poll(() => new URL(page.url()).pathname, {
          timeout: 10_000,
          message: `点 ${step.id} 后 URL 未切到 ${step.path}，实际 ${page.url()}`,
        })
        .toBe(step.path);

      // 没整页刷新：标记还在（goto 会清掉它）
      expect(
        await page.evaluate(() => (window as unknown as { __e2eTitleToken?: string }).__e2eTitleToken),
        `${step.id} 触发了整页刷新，title 断言会退化成 goto 场景`,
      ).toBe("alive");

      await expect(page, `客户端导航到 ${step.path} 后 document.title 应跟随`).toHaveTitle(
        `${step.name} · ${BRAND}`,
      );
    }
  });

  /**
   * #538 残余 2 的错误态分支：接口失败时这些屏仍必须有且仅有一个 h1，
   * 且失败态自己也带标题（不能因为走了 error 分支就没有页面标题）。
   *
   * 注意只失败**页面自己的**取数接口：`/api/me` 也 500 的话 `AuthGate` 会正确地停在
   * 「无法连接本地服务」整屏提示（连外壳都不出），那是登录态守卫的行为，不是本用例的对象。
   */
  test("[OL-33:error-branch] 接口失败时 /match 与 /track 仍恰好一个 h1", async ({ page, api }) => {
    const trackId = await realTrackId(api);

    await page.route("**/api/**", (r) => {
      if (new URL(r.request().url()).pathname === "/api/me") return r.continue();
      return r.fulfill({ status: 500, contentType: "application/json", body: "{}" });
    });
    try {
      for (const [path, label] of [
        [`/match`, "/match 错误态"],
        [`/track/${trackId}`, "/track 错误态"],
      ] as const) {
        await page.goto(path);
        await expectShell(page);
        const h1 = page.locator("h1");
        await expect(h1, `${label} 应恰好有 1 个 h1`).toHaveCount(1);
        expect((await h1.first().innerText()).trim(), `${label} 的 h1 文本不能为空`).not.toBe("");
        // 错误态也要有可读的页面标题，不能退化成品牌名（那等于「不知道自己在哪」）
        expect(await page.title(), `${label} 的 title 不应退回裸品牌名`).not.toBe(BRAND);
      }
    } finally {
      await page.unroute("**/api/**");
    }
  });

  /**
   * #538 残余 4：**展开态**的字号。
   *
   * 抽屉（`<aside class="drawer">`）与对话框都画在 `main` 之外，关着时`body` 里也没有它们。
   * 所以这里真的把抽屉打开，再对 `body` 全量采样。
   *
   * 上一版这条是**空转**的（验证会话实测）：定位器写成 `[data-testid^="job-row-"]`，
   * 而真实 testid 是精确的 `job-row`；`/settings` 也没有 `-confirm`/`-toggle` 后缀，
   * 两处都命中 0 个元素、被 `if (count() > 0)` 静默跳过。现在改为：**先断言入口存在**，
   * 打不开就红，不再允许「什么都没测」也算过。
   */
  test("[OL-33:expanded-font] 打开曲目抽屉与任务抽屉后，抽屉内字号仍 ≥12px", async ({
    page,
    api,
    fixtureLibrary,
  }) => {
    // 需要一个真实曲目，曲库表格里才有行可点
    const scan = await api.scan(fixtureLibrary.id);
    expect(scan.job_id, "扫描应返回 job_id").toBeGreaterThan(0);
    await expect
      .poll(async () => (await api.job(scan.job_id!)).status, { timeout: 60_000, intervals: [500, 1000] })
      .toBe("done");

    await page.goto("/library");
    await expectShell(page);

    // --- 曲目详情抽屉（`DetailPanel` 的 <aside class="drawer">）---
    const rows = tid(page, "track-row");
    await expect
      .poll(async () => rows.count(), { timeout: 20_000, message: "曲库表格应至少有一行曲目" })
      .toBeGreaterThan(0);
    await rows.first().click();

    // 抽屉真的开了：`detail-drawer` 出现且可见，且它**不在 main 里**
    const drawer = tid(page, "detail-drawer");
    await expect(drawer, "点曲目后应出现详情抽屉").toBeVisible({ timeout: 15_000 });
    expect(
      await drawer.evaluate((el) => el.closest("main") === null),
      "抽屉应画在 main 之外——否则只查 main 的旧实现也能覆盖它，这条用例就失去意义",
    ).toBe(true);

    const withDrawer = await sampleVisibleFontSizes(page);
    expect(withDrawer.sampled, "抽屉展开后应采到元素").toBeGreaterThan(0);
    expect(withDrawer.bad, "曲目详情抽屉展开后存在小于 12px 的可见文字").toEqual([]);

    // --- 任务详情抽屉（/jobs 的 `job-detail`）---
    await page.goto("/jobs");
    await expectShell(page);
    const jobRows = tid(page, "job-row");
    await expect
      .poll(async () => jobRows.count(), { timeout: 20_000, message: "/jobs 应至少列出一个任务" })
      .toBeGreaterThan(0);
    await jobRows.first().click();
    await expect(tid(page, "job-detail"), "/jobs 点任务后应出现任务详情").toBeVisible({
      timeout: 15_000,
    });

    const withJobDetail = await sampleVisibleFontSizes(page);
    expect(withJobDetail.sampled).toBeGreaterThan(0);
    expect(withJobDetail.bad, "任务详情展开后存在小于 12px 的可见文字").toEqual([]);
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
    await assertScreen(page, "/track/:id", `编辑曲目 · ${BRAND}`);
  });
});
