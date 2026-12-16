/**
 * Iter 0 纵向烟囱：登录 → 建库 → 扫描 → counts 刷新。
 *
 * 三条操作线在此串起来跑通：
 *   OL-01 登录（happy + wrong-password）
 *   OL-05 onboarding 建库（empty-dir + happy）
 *   OL-06 扫描→counts（finished 分支；running/cancelled 归 Iter 4）
 *
 * 所有断言走 data-testid（见 helpers/selectors.ts），无中文文案 selector。
 * 异步等待用 expect.poll（helpers/wait.ts），无固定 sleep。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import { tid } from "../helpers/selectors";
import { pollText } from "../helpers/wait";
import { concreteRoutes, templateFor, PAGE_ANCHORS } from "../fixtures/routes";
import { routes } from "../../src/routes";
import type { TestApi } from "../helpers/api";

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

test.describe("Iter 0 烟囱 [OL-01][OL-05][OL-06]", () => {
  test("[OL-01:unauthenticated-redirect] 未登录直链被守卫送回登录页", async ({ anonymousPage }) => {
    await anonymousPage.goto("/library");
    await expect(anonymousPage).toHaveURL(/\/login$/, { timeout: 15_000 });
  });

  test("[OL-01:wrong-password] 错误密码给出可读错误且停在登录页", async ({ anonymousPage }) => {
    await anonymousPage.goto("/login");
    await tid(anonymousPage, "login-password").fill("definitely-wrong-password");
    await tid(anonymousPage, "login-submit").click();
    await expect(tid(anonymousPage, "login-error")).toBeVisible();
    await expect(anonymousPage).toHaveURL(/\/login$/);
  });

  test("[OL-01:ime-enter][OL-05:happy][OL-06:finished] 登录→建库→扫描→counts 不刷新页面就更新", async ({ page, api }) => {
    // --- OL-01 happy：UI 登录（LoginPage 在 AuthGate 外，已登录态也能重走一遍） ---
    await page.goto("/login");
    await tid(page, "login-password").fill(process.env.MT_PASSWORD || "music");
    await tid(page, "login-submit").click();
    await expect(page).toHaveURL(/\/library$/, { timeout: 20_000 });
    await tid(page, "app-shell").waitFor({ state: "visible" });

    // --- OL-05 onboarding：建库 ---
    await page.goto("/onboarding");
    await tid(page, "onb-dir").fill(MUSIC_DIR);
    await tid(page, "onb-name").fill(`smoke-${Date.now()}`);
    await tid(page, "onb-submit").click();
    await expect(page).toHaveURL(/\/library$/, { timeout: 30_000 });

    // 双断言：UI 跳转 + API 确认库真的建了
    const libs = await api.listLibraries();
    expect(libs.length).toBeGreaterThan(0);
    const lib = libs[libs.length - 1];
    expect(lib.id).toBeGreaterThan(0);

    // 初始 counts（可能已因建库自动扫描而有数据；用 UI 触发显式扫描）
    await tid(page, "scan-all").click();

    // 等最近一个 job 到终态（UI 触发的扫描）
    const jobs = await api.get<{ items: Array<{ id: number; status: string }> }>("/api/jobs");
    expect(jobs.items.length, "扫描应产生 job").toBeGreaterThan(0);
    const newest = jobs.items[jobs.items.length - 1];
    await expect
      .poll(async () => (await api.job(newest.id)).status, {
        timeout: 60_000,
        intervals: [500, 1000],
        message: `job ${newest.id} 未在 60 秒内到终态`,
      })
      .toBe("done");

    // --- P1 回归：counts 不刷新页面就更新 ---
    const counts = await api.counts(lib.id);
    expect(counts.total, `库 ${lib.id} 应有曲目`).toBeGreaterThan(0);
    await pollText(tid(page, "library-total"), (text) => {
      const n = Number(text.replace(/,/g, "").trim());
      return Number.isFinite(n) && n > 0;
    });
  });

  test("[OL-05:empty-dir] 空目录给出提示且不建库", async ({ page, api }) => {
    const before = await api.listLibraries();
    await page.goto("/onboarding");
    await tid(page, "onb-dir").fill("   ");
    await tid(page, "onb-submit").click();
    await expect(tid(page, "onb-error")).toBeVisible();
    await expect(page).toHaveURL(/\/onboarding$/);
    const after = await api.listLibraries();
    expect(after.length, "空目录不应建库").toBe(before.length);
  });
});

/**
 * Iter 1 · OL-02：全部路由逐条深链可达 + 深链 MIME 回归 + 未知 /api/* 404 JSON。
 *
 * 历史 P0：SPA 深链（/library、/settings）刷新时被服务端按请求路径推成
 * application/octet-stream，浏览器直接下载页面。这里用 HTTP 层断言 MIME，
 * 再逐条打开路由断言页面渲染且没有 JS 运行时错误。
 *
 * 清单**不再手抄**（#497 验收 2）：由 `web/e2e/fixtures/routes.ts` 从 `src/routes.tsx` 派生，
 * 路由表加一条这里自动多测一条。带 `:id` 的路径用库里真实的 id 替换。
 */
test.describe("Iter 1 [OL-02] 深链与路由", () => {
  test("[OL-02:deep-link] 路由表每条深链可达且 /library /settings 返回 text/html", async ({ page, api }) => {
    const paths = concreteRoutes(await realTrackId(api));
    expect(paths.length, "路由表不应为空").toBeGreaterThan(0);
    // 表里声明过、但 App 漏注册的路径会落到「无匹配」空白页，这里逐条挡住。
    for (const path of paths) {
      const res = await page.goto(path);
      expect(res, `${path} 应拿到 HTTP 响应`).not.toBeNull();
      expect(res!.ok(), `${path} -> HTTP ${res!.status()}`).toBe(true);
      // 不依赖中文文案 / CSS 选择器：直接看渲染后的 HTML 长度，防住「200 但空白页」。
      await expect
        .poll(async () => (await page.content()).length, {
          timeout: 15_000,
          message: `${path} 渲染内容为空`,
        })
        .toBeGreaterThan(800);
    }

    // 占位页（`<Placeholder>`）只允许出现在 status=placeholder 的路由。
    // 真实页面被占位页顶掉时长度断言抓不住（占位页也有内容），这里逐条判定：
    // 之前 `/settings-tuning` 就是「页面写好了、路由却挂在占位页后面」。
    // 先等页面渲染（外壳/登录表单/占位页）再数，否则数到的是上一页，断言恒真。
    for (const path of paths) {
      await page.goto(path);
      const template = templateFor(path);
      const route = routes.find((r) => r.path === template);
      expect(route, `${path} 不在路由表里`).toBeTruthy();
      if (route!.status === "placeholder") {
        await expect(tid(page, "route-placeholder")).toBeVisible({ timeout: 15_000 });
        continue;
      }
      // 等页面渲染完成：要么有外壳（绝大多数页），要么是登录页（无外壳）。
      await expect
        .poll(
          async () =>
            (await tid(page, "app-shell").count()) + (await tid(page, "login-password").count()),
          { timeout: 15_000, message: `${path} 没有渲染出外壳或登录表单` },
        )
        .toBeGreaterThan(0);
      expect(
        await tid(page, "route-placeholder").count(),
        `${path}（${route!.status}）落到了占位页`,
      ).toBe(0);

      // 这一屏渲染的必须是它自己，而不是别的页面（#497 验证残余 2）。
      const anchor = PAGE_ANCHORS[template!];
      if (anchor) {
        const el = tid(page, anchor.testId);
        await expect(el, `${path} 缺少本页锚点 ${anchor.testId}`).toHaveCount(1);
        if (anchor.attr) {
          const { name, value } = anchor.attr;
          await expect(el, `${path} 渲染的不是本页（${name}=${value}）`).toHaveAttribute(
            name,
            value,
          );
        }
      }
    }

    // MIME 回归：深链必须按 index.html 的 Content-Type 走，不能被当文件下载。
    for (const path of ["/library", "/settings"]) {
      const res = await page.request.get(path);
      expect(res.ok(), `${path} -> HTTP ${res.status()}`).toBe(true);
      expect(res.headers()["content-type"] ?? "", `${path} 应为 HTML 深链`).toContain("text/html");
    }
  });

  /**
   * #497 验证残余 1：别名的**目的地**也要钉住。
   * 反例：把 `/import/map` 的目标从 `/import` 改成 `/library`，用户在没有任何报错的情况下
   * 落到了完全不同的屏。别名现在一律由路由表的 `redirectTo` 渲染，这条断言盯的就是那个值。
   */
  test("[OL-02:alias-target] 别名落到路由表声明的目标页", async ({ page }) => {
    await page.goto("/import/map");
    await expect(page).toHaveURL(/\/import$/, { timeout: 15_000 });
    await tid(page, "app-shell").waitFor({ state: "visible" });

    // /duplicates 自 #491 起是**真实页面**，不再是别名（这里曾被旧断言钉成
    // `/library?smart=duplicate`，与 routes.tsx 冲突，导致用例永久红）。
    await page.goto("/duplicates");
    await expect(page).toHaveURL(/\/duplicates$/, { timeout: 15_000 });
    await tid(page, "duplicates-console").waitFor({ state: "visible" });

    // 另一个真实别名：/locks → /library?smart=locked
    await page.goto("/locks");
    await expect(page).toHaveURL(/\/library\?smart=locked/, { timeout: 15_000 });
  });

  /**
   * #497 验收 1：`/plugins/:id` 必须是**真页面**，不是通用占位页。
   * 之前只注册了固定路径 `/plugins/x`，其它 id 落到 `<Placeholder>`（「路由骨架已就绪」）。
   */
  test("[OL-02:plugin-id-route] 任意插件 id 都渲染插件详情页，不再落到占位页", async ({ page }) => {
    await page.goto("/plugins/builtin-somewhere-else");
    await tid(page, "plugin-detail-title").waitFor({ state: "visible" });
    await expect(tid(page, "plugin-detail-id")).toContainText("builtin-somewhere-else");
    // 占位页（`Placeholder`）不该出现：出现说明又退回了「只注册 /plugins/x」。
    await expect(tid(page, "route-placeholder")).toHaveCount(0);
  });

  test("[OL-02:api-404] 未知 /api/* 返回 404 JSON 而不是 SPA 的 index.html", async ({ page }) => {
    const res = await page.request.get("/api/nope");
    expect(res.status(), "未知接口必须是 404").toBe(404);
    expect(res.headers()["content-type"] ?? "", "404 必须是 JSON").toContain("application/json");
    const body = (await res.json()) as { code?: number; message?: string };
    expect(typeof body.code, "错误体应带数字 code").toBe("number");
    expect(typeof body.message, "错误体应带 message").toBe("string");
    expect(body.message?.length, "错误消息不应为空").toBeGreaterThan(0);
  });

  test("[OL-02:no-console-error] 逐条打开路由表全部路由没有 JS 运行时/控制台错误", async ({ page, api }) => {
    const jsErrors: string[] = [];
    page.on("pageerror", (e) => jsErrors.push(`${page.url()}: ${e.message}`));
    page.on("console", (msg) => {
      if (msg.type() !== "error") return;
      const text = msg.text();
      // 被 external-stub 主动 abort 的资源噪声不算前端脚本错误。
      if (/Failed to load resource|net::ERR_/.test(text)) return;
      jsErrors.push(`${page.url()}: console: ${text}`);
    });
    for (const path of concreteRoutes(await realTrackId(api))) {
      await page.goto(path);
      await expect
        .poll(async () => (await page.content()).length, {
          timeout: 15_000,
          message: `${path} 渲染内容为空`,
        })
        .toBeGreaterThan(800);
    }
    expect(jsErrors, `JS 运行时错误：${jsErrors.slice(0, 3).join(" | ")}`).toEqual([]);
  });

  /**
   * R135：懒加载页面 chunk 拉取失败时不能整页白屏；给可恢复错误页，重试重新加载。
   */
  test("[OL-03:route-chunk-error-retry] 页面 chunk 失败显示错误页，重试后恢复", async ({ page }) => {
    let aborted = 0;
    await page.route("**/assets/HistoryPage-*.js", (route) => {
      if (aborted++ === 0) return route.abort();
      return route.continue();
    });
    await page.goto("/history");
    const err = tid(page, "route-error");
    await expect(err).toBeVisible({ timeout: 15_000 });
    await expect(err).toContainText("页面加载失败");
    await expect(tid(page, "app-shell")).toHaveCount(0);

    await tid(page, "route-error-retry").click();
    await expect(page).toHaveURL(/\/history$/);
    await tid(page, "app-shell").waitFor({ state: "visible", timeout: 15_000 });
    await expect(tid(page, "route-error")).toHaveCount(0);
  });

  /**
   * 错误页的「回到曲库」要能离开错误态：路由变化后错误边界重置（不是被困在错误页）。
   */
  test("[OL-03:route-chunk-error-home] 错误页点回到曲库可离开错误态", async ({ page }) => {
    await page.route("**/assets/HistoryPage-*.js", (route) => route.abort());
    await page.goto("/history");
    await expect(tid(page, "route-error")).toBeVisible({ timeout: 15_000 });
    await tid(page, "route-error-home").click();
    await expect(page).toHaveURL(/\/library$/, { timeout: 15_000 });
    await tid(page, "app-shell").waitFor({ state: "visible", timeout: 15_000 });
    await expect(tid(page, "route-error")).toHaveCount(0);
  });
});
