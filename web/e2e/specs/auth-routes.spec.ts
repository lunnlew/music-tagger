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
 * Iter 1 · OL-02：21 条路由逐条深链可达 + 深链 MIME 回归 + 未知 /api/* 404 JSON。
 *
 * 历史 P0：SPA 深链（/library、/settings）刷新时被服务端按请求路径推成
 * application/octet-stream，浏览器直接下载页面。这里用 HTTP 层断言 MIME，
 * 再逐条打开路由断言页面渲染且没有 JS 运行时错误。
 * 路由表与 web/src/routes.tsx 的 21 条一一对应；带参路由用仓库内固定值替换。
 */
const ROUTES_21 = [
  "/login",
  "/onboarding",
  "/library",
  "/track/1", // /track/:id
  "/match",
  "/review",
  "/encoding",
  "/organize",
  "/history",
  "/jobs",
  "/import",
  "/import/map",
  "/export",
  "/locks",
  "/duplicates",
  "/trash",
  "/plugins/x", // /plugins/:id（App.tsx 注册的固定样例）
  "/settings",
  "/settings-automation",
  "/settings-sources",
  "/settings-library",
];

test.describe("Iter 1 [OL-02] 深链与路由", () => {
  test("[OL-02:deep-link] 21 条路由深链可达且 /library /settings 返回 text/html", async ({ page }) => {
    expect(ROUTES_21, "清单固定 21 条路由").toHaveLength(21);
    for (const path of ROUTES_21) {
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

    // MIME 回归：深链必须按 index.html 的 Content-Type 走，不能被当文件下载。
    for (const path of ["/library", "/settings"]) {
      const res = await page.request.get(path);
      expect(res.ok(), `${path} -> HTTP ${res.status()}`).toBe(true);
      expect(res.headers()["content-type"] ?? "", `${path} 应为 HTML 深链`).toContain("text/html");
    }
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

  test("[OL-02:no-console-error] 逐条打开 21 条路由没有 JS 运行时/控制台错误", async ({ page }) => {
    const jsErrors: string[] = [];
    page.on("pageerror", (e) => jsErrors.push(`${page.url()}: ${e.message}`));
    page.on("console", (msg) => {
      if (msg.type() !== "error") return;
      const text = msg.text();
      // 被 external-stub 主动 abort 的资源噪声不算前端脚本错误。
      if (/Failed to load resource|net::ERR_/.test(text)) return;
      jsErrors.push(`${page.url()}: console: ${text}`);
    });
    for (const path of ROUTES_21) {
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
});
