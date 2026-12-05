/**
 * Iter 1 · OL-29 数据源开关 → 关闭后零请求（只读面）。
 *
 * 在一次性 fixture 库上扫描出曲目，UI 关闭 MusicBrainz，再走 UI「查标签」触发匹配。
 * 浏览器侧统计外部请求数；服务端侧用 /api/match 的 409 源禁用gate 做双断言，
 * 证明没有进入任何外部源查询。测试结束恢复原数据源配置。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import { tid, expectShell } from "../helpers/selectors";
import type { TestApi } from "../helpers/api";

const ON = /(?:^|\s)on(?:\s|$)/;
const LOCAL_HOSTS = ["127.0.0.1", "localhost", "0.0.0.0"];

interface SourceInfo {
  id: string;
  name: string;
  kind: string;
  trust: number;
  enabled: boolean;
}

async function switchLibrary(page: import("playwright").Page, id: number) {
  await tid(page, "library-switcher").click();
  await expect(tid(page, "library-menu")).toBeVisible();
  await tid(page, `library-menu-item-${id}`).click();
  await expect(tid(page, "library-menu")).toBeHidden();
}

async function scanFixture(api: TestApi, id: number) {
  const scan = await api.scan(id);
  expect(scan.job_id, "扫描应返回 job_id").toBeGreaterThan(0);
  await expect
    .poll(async () => (await api.job(scan.job_id!)).status, {
      timeout: 60_000,
      intervals: [500, 1000],
      message: `job ${scan.job_id} 未在 60 秒内到终态`,
    })
    .toBe("done");
}

test.describe("Iter 1 [OL-29] 数据源开关 → 零请求", () => {
  test("[OL-29:zero-requests-after-off] 关闭 MusicBrainz 后从 UI 触发匹配且外部请求数为 0", async ({ page, api, fixtureLibrary }) => {
    const original = await api.get<SourceInfo[]>("/api/sources");
    const mb = original.find((s) => s.id === "musicbrainz");
    expect(mb, "/api/sources 应声明 musicbrainz 源").toBeTruthy();

    await scanFixture(api, fixtureLibrary.id);
    const libs = await api.listLibraries();
    expect(libs.find((l) => l.id === fixtureLibrary.id)?.base_dir, "fixture 库应指向音频夹具目录").toBe(
      MUSIC_DIR,
    );
    const tracks = await api.get<{ items: Array<{ id: number }> }>(
      `/api/tracks?library_id=${fixtureLibrary.id}&offset=0&limit=10`,
    );
    expect(tracks.items.length, "fixture 库应有曲目可匹配").toBeGreaterThan(0);

    const external: string[] = [];
    page.on("request", (req) => {
      const u = new URL(req.url());
      if (u.protocol !== "http:" && u.protocol !== "https:") return;
      if (LOCAL_HOSTS.includes(u.hostname) || u.hostname.endsWith(".local")) return;
      external.push(req.url());
    });
    let uiMatchStatus = 0;
    page.on("response", (res) => {
      if (new URL(res.url()).pathname === "/api/match") uiMatchStatus = res.status();
    });

    try {
      await page.goto("/settings-sources");
      await expectShell(page);
      await expect(tid(page, "sources-list")).toBeVisible();
      await expect(tid(page, "source-row-musicbrainz")).toBeVisible();
      const toggle = tid(page, "source-toggle-musicbrainz");
      // 只在原本开着时点一次；已经是关的就保持关，避免误开。
      if (mb!.enabled) {
        await expect(toggle, "切换前 MB 应为开").toHaveClass(ON);
        await toggle.click();
      }
      await expect(toggle, "UI 开关应变成关").not.toHaveClass(ON);
      const after = await api.get<SourceInfo[]>("/api/sources");
      expect(after.find((s) => s.id === "musicbrainz")?.enabled, "API 应确认 MB 已关").toBe(false);

      // 从 UI 走：曲库 → 查标签 → /match（MatchPage 会自动 POST /api/match）。
      await page.goto("/library");
      await switchLibrary(page, fixtureLibrary.id);
      await expect(tid(page, "library-find-tags")).toBeEnabled();
      await tid(page, "library-find-tags").click();
      await expect(page).toHaveURL(/\/match$/, { timeout: 15_000 });

      await expect
        .poll(() => uiMatchStatus, {
          timeout: 15_000,
          message: "UI 未发起 /api/match",
        })
        .toBeGreaterThan(0);
      expect(uiMatchStatus, "源已禁用时 /api/match 应返回 409").toBe(409);
      expect(external, `关闭源后仍有外部请求：${external.slice(0, 3).join(" | ")}`).toEqual([]);

      // API 侧再独立确认一次 gate（不依赖 UI 结果）。
      const direct = await page.request.post("/api/match", {
        data: { track_id: tracks.items[0].id },
        headers: { Origin: new URL(page.url()).origin },
      });
      expect(direct.status(), "直接调用也应被源 gate 拦住").toBe(409);
      const body = (await direct.json()) as { code?: number };
      expect(body.code, "错误码应指向源禁用").toBe(2);
    } finally {
      // 恢复原配置：一次性 server 也会被后续 spec 复用，别把 MB 一直关掉。
      const restored = await page.request.put("/api/sources", {
        data: { sources: original },
        // 写请求必须带 Origin（服务端 CSRF 防护），page.request 不会自动补
        headers: { Origin: new URL(page.url()).origin },
      });
      expect(restored.ok(), `恢复数据源配置失败 HTTP ${restored.status()}`).toBe(true);
      const check = await api.get<SourceInfo[]>("/api/sources");
      expect(check.find((s) => s.id === "musicbrainz")?.enabled).toBe(Boolean(mb!.enabled));
    }
  });
});

test.describe("#532 数据源页失败态", () => {
  test("[OL-29:sources-error-retry] 源列表失败给可重试错误态，重试后恢复真实列表", async ({ page }) => {
    // 桩只接管 GET：PUT（开关）仍走真实后端，本用例不该碰它。
    let failGet = true;
    const source = { id: "musicbrainz", name: "MusicBrainz", kind: "api", trust: 1, enabled: true };
    await page.route("**/api/sources", (route) => {
      if (route.request().method() !== "GET") return route.fallback();
      if (failGet) {
        return route.fulfill({
          status: 503,
          contentType: "application/json",
          body: JSON.stringify({ ok: false, message: "unavailable" }),
        });
      }
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify([source]),
      });
    });

    await page.goto("/settings-sources");
    await expectShell(page);

    // 失败态：带状态码、带重试，且不得渲染假的源列表（旧行为是一行没有出口的说明）
    await expect(tid(page, "sources-error")).toBeVisible();
    await expect(tid(page, "sources-error")).toContainText("503");
    await expect(tid(page, "source-row-musicbrainz")).toHaveCount(0);

    failGet = false;
    await tid(page, "sources-error-retry").click();
    await expect(tid(page, "source-row-musicbrainz")).toBeVisible();
    await expect(tid(page, "sources-error")).toHaveCount(0);
  });
});

test.describe("#496 数据源页：凭据说清是哪一个 + 桌面专属开关", () => {
  test("[OL-29:credential-provenance] 已保存的 token 显示尾号与来源，没配置时说明怎么填", async ({ page }) => {
    // 两个配置接口分别打桩：Discogs 已保存（界面配置），AcoustID 还没配置。
    // 断言的是用户能读到的说明行，不再依赖 placeholder 里塞 key_hint。
    await page.route("**/api/discogs/config", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          enabled: false,
          has_key: true,
          key_hint: "…AB12",
          source: "db",
          rate_limit: "60/min（已认证）",
        }),
      }),
    );
    await page.route("**/api/acoustid/config", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ enabled: false, has_key: false, key_hint: "", source: "db" }),
      }),
    );

    await page.goto("/settings-sources");
    await expectShell(page);

    const dg = tid(page, "discogs-credential-summary");
    await expect(dg).toBeVisible();
    // 名字必须是这一条凭据：把 label 换成另一条时，用户就被指到别的 key 上了。
    await expect(dg).toContainText("Discogs");
    await expect(dg).not.toContainText("AcoustID");
    await expect(dg).toContainText("…AB12");
    await expect(dg).toContainText("界面配置");
    await expect(tid(page, "discogs-token-input")).toHaveAttribute("placeholder", /留空/);

    const aid = tid(page, "acoustid-credential-summary");
    await expect(aid).toBeVisible();
    await expect(aid).toContainText("AcoustID");
    await expect(aid).not.toContainText("Discogs");
    await expect(aid).toContainText("还没配置");
    await expect(tid(page, "acoustid-key-input")).toHaveAttribute("placeholder", /API key|key/i);

    // 区块标题不再挂问号：以前问号按钮会进 h2 的可访问名（读屏念成「已启用的源 问号」）。
    // 用 ariaSnapshot 断言可访问名就是标题本身——比断言 .hint 的 count 更贴近「读屏听到什么」。
    await expect(tid(page, "sources-heading")).toHaveAccessibleName("已启用的源");
    await expect(tid(page, "acoustid-heading")).toHaveAccessibleName("AcoustID 指纹查询");
  });

  test("[OL-29:desktop-only-disabled] 网页版里开机自启/托盘/单实例禁用并给理由", async ({ page }) => {
    await page.goto("/settings");
    await expectShell(page);
    const section = tid(page, "settings-startup");
    await expect(section).toBeVisible();
    await expect(tid(page, "settings-startup-web-note")).toContainText("仅桌面端生效");
    // 三个开关都不可点：点了只写一个没人读的 localStorage。
    for (const label of ["开机自启", "最小化到托盘", "单实例"]) {
      const sw = section.getByRole("switch", { name: label });
      await expect(sw).toBeDisabled();
    }
  });
});
