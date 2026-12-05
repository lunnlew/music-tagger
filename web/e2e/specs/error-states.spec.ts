/**
 * 错误态（#495）：列表 / 详情 / 统计接口失败不得伪装成空态或 0 计数。
 *
 * 覆盖用户能走到的地方：曲库列表、曲目详情、任务列表、回收区，外加曲库统计与编码体检。
 *
 * 断言的全是用户看得见的结果：
 *   - 请求失败 → 出现错误态，且「共 0 首 / 没有匹配的艺术家 / 还没有任务 / 回收区是空的」这类句子不出现；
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

  test("[OL-32:track-detail-500] 曲目详情 500 不伪装成「无标签曲目」，重试后编辑区回来", async ({ page, api }) => {
    const libId = await scannedLibrary(api);
    try {
      const firstPage = await api.get<{ items: { id: number }[] }>(
        `/api/tracks?library_id=${libId}&offset=0&limit=1`,
      );
      const trackId = firstPage.items[0]?.id;
      expect(trackId, "fixture 库应扫出至少一首曲目").toBeTruthy();

      const detailPattern = `**/api/tracks/${trackId}`;
      await page.route(detailPattern, serverError);

      await page.goto(`/track/${trackId}`);
      await expectShell(page);

      // base 上这里是一首「（无标题）／全部未设置」的假曲目，右栏的页签也照常挂着——
      // 先钉住那个假曲目不在。
      await expect(tid(page, "track-tab-ops")).toBeHidden();
      await expect(tid(page, "track-error")).toBeVisible();
      await expect(tid(page, "track-error-retry")).toBeVisible();

      await page.unroute(detailPattern);
      await tid(page, "track-error-retry").click();
      await expect(tid(page, "track-error")).toBeHidden();
      await expect(tid(page, "track-tab-ops")).toBeVisible();
    } finally {
      await page.unroute("**/api/tracks/*").catch(() => {});
      await api.deleteLibrary(libId);
    }
  });

  test("[OL-32:jobs-500] 任务列表 500 时说「不是没有任务」，并给重试", async ({ page }) => {
    const jobsPattern = "**/api/jobs";
    await page.route(jobsPattern, serverError);

    await page.goto("/jobs");
    await expectShell(page);

    // base 上这句是「还没有任务。在曲库点一次「扫描」…」—— 把失败读成没跑过。
    // 用已有的 .jobs-lead 钩子断言，这样「基线为什么红」是行为差异，不是找不到新 testid。
    await expect(page.locator(".jobs-lead")).not.toHaveText(/还没有任务/);
    await expect(tid(page, "jobs-error")).toBeVisible();
    await expect(tid(page, "jobs-error-retry")).toBeVisible();
    await expect(tid(page, "jobs-total")).toHaveText("—");
    // #532 第 6 条：底栏三个计数原先在失败时仍写「进行中 0 · 已完成 0」，
    // 与同屏的「—」并存 —— 那读起来是「我什么都没跑过」。未知不等于 0。
    // 用外壳已有的状态栏钩子断言，这样「基线为什么红」是行为差异（写着 0），
    // 不是找不到新 testid。
    await expect(page.locator(".shell-statusbar")).not.toContainText(/进行中\s*0/);
    await expect(tid(page, "jobs-running")).toHaveText("—");
    await expect(tid(page, "jobs-done")).toHaveText("—");
    // 错误态与空态互斥：不能一边说「加载失败」一边说「还没有任务」。
    await expect(tid(page, "jobs-empty")).toHaveCount(0);

    await page.unroute(jobsPattern);
    await tid(page, "jobs-error-retry").click();
    await expect(tid(page, "jobs-error")).toBeHidden();
  });

  test("[OL-32:trash-500] 回收区 500 不显示「回收区是空的」，重试后恢复", async ({ page }) => {
    const trashPattern = "**/api/trash";
    await page.route(trashPattern, serverError);

    await page.goto("/trash");
    await expectShell(page);

    // base 上「回收区是空的」教学空态就在这儿 —— 失败被伪装成空。
    await expect(tid(page, "trash-empty")).toBeHidden();
    await expect(tid(page, "trash-error")).toBeVisible();
    await expect(tid(page, "trash-error-retry")).toBeVisible();
    await expect(tid(page, "trash-count")).toHaveText("—");
    // #532 第 7 条：左栏 4 个筛选 chip 的计数原先在失败时仍写「全部 0 / 今天 0」，
    // 与同屏的「—」并存。未知不等于 0。
    for (const k of ["all", "today", "7d", "30d"]) {
      await expect(tid(page, `trash-bucket-${k}`)).toContainText("—");
    }

    await page.unroute(trashPattern);
    await tid(page, "trash-error-retry").click();
    await expect(tid(page, "trash-error")).toBeHidden();
    await expect(tid(page, "trash-empty")).toBeVisible();
    // 恢复后 chip 计数回到真实数字（fixture 里回收区是空的，所以 0 是真的）
    await expect(tid(page, "trash-bucket-all")).not.toContainText("—");
  });

  test("[OL-32:gaps-500] 缺口页 500 时不给一排 0，错误态可重试", async ({ page }) => {
    const gapsPattern = "**/api/libraries/*/gaps";
    await page.route(gapsPattern, serverError);

    await page.goto("/gaps");
    await expectShell(page);

    // base 上这张网格照渲染，「缺封面 0 首」一排 0 —— 读起来是「这个库没有缺口」
    await expect(tid(page, "gap-card-no_cover")).toBeHidden();
    await expect(tid(page, "gaps-error")).toBeVisible();
    await expect(tid(page, "gaps-error-retry")).toBeVisible();

    await page.unroute(gapsPattern);
    await tid(page, "gaps-error-retry").click();
    await expect(tid(page, "gaps-error")).toBeHidden();
    await expect(tid(page, "gap-card-no_cover")).toBeVisible();
  });

  test("[OL-32:logs-500] 日志页 500 不写「还没有日志」，错误态可重试", async ({ page }) => {
    const logsPattern = "**/api/logs*";
    await page.route(logsPattern, serverError);

    await page.goto("/logs");
    await expectShell(page);

    await expect(tid(page, "logs-error")).toBeVisible();
    await expect(tid(page, "logs-error-retry")).toBeVisible();
    // 概览里的「0 行」同样是谎报
    await expect(tid(page, "log-count-all")).toHaveText("—");

    await page.unroute(logsPattern);
    await tid(page, "logs-error-retry").click();
    await expect(tid(page, "logs-error")).toBeHidden();
    await expect(tid(page, "log-count-all")).not.toHaveText("—");
  });

  test("[OL-32:review-500] 复核队列 500 时底栏计数写「—」，错误态可重试", async ({ page }) => {
    const proposalsPattern = "**/api/scrape/proposals*";
    const resolvedPattern = "**/api/scrape/resolved*";
    await page.route(proposalsPattern, serverError);
    // 「已处理」是另一个接口：它失败时「已接受 / 已跳过」也不能写 0（那是「没处理过」的结论）。
    await page.route(resolvedPattern, serverError);

    await page.goto("/review");
    await expectShell(page);

    await expect(tid(page, "review-open-count")).toHaveText("—");
    await expect(tid(page, "review-error")).toBeVisible();
    await expect(tid(page, "review-error-retry")).toBeVisible();
    // #532 第 7 条：顶部 5 个视图页签的计数原先在失败时仍写「全部 0 / 有改动 0」，
    // 与底栏的「—」同屏并存。未知不等于 0。
    for (const k of ["all", "changes", "conflict", "script", "handled"]) {
      await expect(tid(page, `review-tab-${k}`)).toContainText("—");
    }
    await expect(tid(page, "review-accepted-count")).toHaveText("—");
    await expect(tid(page, "review-skipped-count")).toHaveText("—");

    await page.unroute(proposalsPattern);
    await page.unroute(resolvedPattern);
    await tid(page, "review-error-retry").click();
    await expect(tid(page, "review-error")).toBeHidden();
    await expect(tid(page, "review-open-count")).not.toHaveText("—");
    await expect(tid(page, "review-tab-all")).not.toContainText("—");
  });

  test("[OL-32:organize-500] 整理预览 500 时统计写「—」，错误态可重试", async ({ page, api }) => {
    const libId = await scannedLibrary(api);
    try {
      await page.addInitScript((id: number) => localStorage.setItem("mt.library", String(id)), libId);
      const planPattern = "**/api/organize/plan";
      await page.route(planPattern, serverError);

      await page.goto("/organize");
      await expectShell(page);

      await expect(tid(page, "org-total")).toHaveText("—");
      await expect(tid(page, "organize-error")).toBeVisible();
      await expect(tid(page, "organize-error-retry")).toBeVisible();

      await page.unroute(planPattern);
      await tid(page, "organize-error-retry").click();
      await expect(tid(page, "organize-error")).toBeHidden();
      await expect(tid(page, "org-total")).not.toHaveText("—");
    } finally {
      await page.unroute("**/api/organize/plan").catch(() => {});
      await api.deleteLibrary(libId);
    }
  });

  test("[OL-32:match-500] 匹配页曲目列表 500 时给错误态，不写「没有候选」", async ({ page, api }) => {
    const libId = await scannedLibrary(api);
    try {
      await page.addInitScript((id: number) => localStorage.setItem("mt.library", String(id)), libId);
      const tracksPattern = "**/api/tracks*";
      await page.route(tracksPattern, serverError);

      await page.goto("/match");
      await expectShell(page);

      await expect(tid(page, "match-error")).toBeVisible();
      await expect(tid(page, "match-error-retry")).toBeVisible();

      await page.unroute(tracksPattern);
      await tid(page, "match-error-retry").click();
      await expect(tid(page, "match-error")).toBeHidden();
    } finally {
      await page.unroute("**/api/tracks*").catch(() => {});
      await api.deleteLibrary(libId);
    }
  });

  test("[OL-32:history-500] 版本链 500 不写「还没有版本记录」，计数写「—」", async ({ page, api }) => {
    const libId = await scannedLibrary(api);
    try {
      const firstPage = await api.get<{ items: { id: number }[] }>(
        `/api/tracks?library_id=${libId}&offset=0&limit=1`,
      );
      const trackId = firstPage.items[0]?.id;
      expect(trackId, "fixture 库应扫出至少一首曲目").toBeTruthy();

      const versionsPattern = `**/api/tracks/${trackId}/versions`;
      await page.route(versionsPattern, serverError);

      await page.goto(`/history?track=${trackId}`);
      await expectShell(page);

      // base 上这里是「这首曲目还没有版本记录」的教学空态 + 「共 0 条记录」
      await expect(tid(page, "history-empty")).toBeHidden();
      await expect(tid(page, "history-count")).toHaveText("—");
      await expect(tid(page, "history-error")).toBeVisible();
      await expect(tid(page, "history-error-retry")).toBeVisible();

      await page.unroute(versionsPattern);
      await tid(page, "history-error-retry").click();
      await expect(tid(page, "history-error")).toBeHidden();
      // 恢复后计数回到真实值（这一首有没有版本记录取决于扫描结果，所以只钉「不再是 —」）
      await expect(tid(page, "history-count")).not.toHaveText("—");
    } finally {
      await page.unroute("**/api/tracks/*/versions").catch(() => {});
      await api.deleteLibrary(libId);
    }
  });

  // #495 / #536：「已处理」页签的数据源是 /api/scrape/resolved，和队列接口是两回事。
  // 用户能看到的两种错误结局以前都会被说成「没有记录」或「整块消失」。
  const emptyQueue = (route: import("playwright").Route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ items: [], total: 0, limit: 500, offset: 0, has_more: false }),
    });

  const resolvedAccepted = (trackId: number, title: string) => (route: import("playwright").Route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({
        items: [
          {
            track_id: trackId,
            score: 80,
            current: { title, artist: "E2E Artist", album: "E2E Album" },
            proposals: [{ field: "title", from: null, to: `${title} (new)`, source: "MusicBrainz", script_only: false }],
            resolution: "accepted",
            resolved_at: 1_760_000_000 + trackId,
          },
        ],
        total: 1,
      }),
    });

  test("[OL-32:review-handled-500] 已处理记录 500 时给错误态，不写「还没有处理记录」", async ({ page }) => {
    const resolvedPattern = "**/api/scrape/resolved*";
    await page.route("**/api/scrape/proposals*", emptyQueue);
    await page.route(resolvedPattern, serverError);

    await page.goto("/review");
    await expectShell(page);
    await tid(page, "review-tab-handled").click();

    // 失败不得伪装成空态：错误态出现，「还没有处理记录」与「复核队列为空」都不许出现
    await expect(tid(page, "review-resolved-error")).toBeVisible();
    await expect(tid(page, "review-resolved-error-retry")).toBeVisible();
    // #587 R2：有状态码的服务端错误要如实报状态码，不能笼统说成「后端不可达」
    await expect(tid(page, "review-resolved-error").locator(".t")).toContainText("HTTP 500");
    await expect(tid(page, "review-handled-empty")).toHaveCount(0);
    await expect(tid(page, "review-empty")).toHaveCount(0);

    // 撤掉打桩再点重试：真的没有处理记录时，才显示空态
    await page.unroute(resolvedPattern);
    await page.route(resolvedPattern, emptyQueue);
    await tid(page, "review-resolved-error-retry").click();
    await expect(tid(page, "review-resolved-error")).toBeHidden();
    await expect(tid(page, "review-handled-empty")).toBeVisible();

    await page.unroute(resolvedPattern).catch(() => {});
  });

  test("[OL-32:review-handled-queue-500] 队列 500 不再连带藏掉「已处理」列表", async ({ page }) => {
    const proposalsPattern = "**/api/scrape/proposals*";
    const resolvedPattern = "**/api/scrape/resolved*";
    await page.route(proposalsPattern, serverError);
    await page.route(resolvedPattern, resolvedAccepted(902, "Old Accepted"));

    await page.goto("/review");
    await expectShell(page);
    // 队列自己的错误态照旧
    await expect(tid(page, "review-error")).toBeVisible();

    // 「已处理」列表读的是另一个接口：队列挂了，它必须还在
    await tid(page, "review-tab-handled").click();
    await expect(tid(page, "review-row-902")).toBeVisible();
    await expect(tid(page, "review-resolved-error")).toHaveCount(0);
    await expect(tid(page, "review-handled-empty")).toHaveCount(0);

    await page.unroute(proposalsPattern).catch(() => {});
    await page.unroute(resolvedPattern).catch(() => {});
  });

  // #587 R1：resolved 失败只属于「已处理」页签。若把它抬到页面级，用户在「全部」
  // 页签下会看到整个复核队列被一条「已处理记录加载失败」顶掉——队列明明还能用。
  test("[OL-32:review-resolved-scope] resolved 500 只影响「已处理」页签，不顶掉复核队列", async ({ page }) => {
    const resolvedPattern = "**/api/scrape/resolved*";
    await page.route("**/api/scrape/proposals*", emptyQueue);
    await page.route(resolvedPattern, serverError);

    await page.goto("/review");
    await expectShell(page);

    // 「全部」页签照常显示队列自己的结论（这里队列为空），不出现已处理的错误态
    await expect(tid(page, "review-empty")).toBeVisible();
    await expect(tid(page, "review-resolved-error")).toHaveCount(0);
    await expect(tid(page, "review-handled-empty")).toHaveCount(0);

    // 切到「已处理」才轮到它自己的错误态
    await tid(page, "review-tab-handled").click();
    await expect(tid(page, "review-resolved-error")).toBeVisible();

    await page.unroute(resolvedPattern).catch(() => {});
  });

  // #587 R2：没有状态码（连不上）时说「后端不可达」，不许冒充 HTTP 状态。
  test("[OL-32:review-handled-unreachable] resolved 连不上时错误态说「后端不可达」", async ({ page }) => {
    const resolvedPattern = "**/api/scrape/resolved*";
    await page.route("**/api/scrape/proposals*", emptyQueue);
    await page.route(resolvedPattern, (route) => route.abort("failed"));

    await page.goto("/review");
    await expectShell(page);
    await tid(page, "review-tab-handled").click();

    await expect(tid(page, "review-resolved-error")).toBeVisible();
    await expect(tid(page, "review-resolved-error").locator(".t")).toContainText("后端不可达");
    await expect(tid(page, "review-resolved-error").locator(".t")).not.toContainText("HTTP");
    await expect(tid(page, "review-handled-empty")).toHaveCount(0);

    await page.unroute(resolvedPattern).catch(() => {});
  });

  // #587 R3：resolved 还在途时是「未知」，不是「没有记录」。
  test("[OL-32:review-handled-loading] resolved 在途先给读取中，不说「还没有处理记录」", async ({ page }) => {
    const resolvedPattern = "**/api/scrape/resolved*";
    await page.route("**/api/scrape/proposals*", emptyQueue);
    let release: () => void = () => {};
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    await page.route(resolvedPattern, async (route) => {
      await gate;
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ items: [], total: 0 }),
      });
    });

    await page.goto("/review");
    await expectShell(page);
    await tid(page, "review-tab-handled").click();

    // 请求没回来：只能说「读取中」，不能说「还没有处理记录」
    await expect(tid(page, "review-handled-loading")).toBeVisible();
    await expect(tid(page, "review-handled-empty")).toHaveCount(0);

    release();
    await expect(tid(page, "review-handled-loading")).toBeHidden();
    await expect(tid(page, "review-handled-empty")).toBeVisible();

    await page.unroute(resolvedPattern).catch(() => {});
  });
});
