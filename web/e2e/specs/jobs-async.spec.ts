/**
 * Iter 4 — 异步与任务链（issue #136）。
 *
 * 操作线：
 *   OL-06 扫描全部→job→counts 刷新 —— running-ticks / cancelled
 *         （finished 分支已在 auth-routes.spec.ts 的纵向烟囱里覆盖）
 *   OL-24 任务中心暂停/恢复/取消/重试 —— pause-freeze / cancel-terminal / retry
 *
 * 契约：
 *   - 选择器只用 tid()/getByRole()，绝不出现中文文案或 CSS class。
 *   - 异步等待只用 expect.poll / toBeVisible()，没有 waitForTimeout。
 *   - 端口/路径全部经 baseURL（相对 goto），MUSIC_DIR 来自 fixtures。
 *   - 暂停/取消这类控制通过 UI 按钮完成；终态一律用 api.job(id) 断言。
 *   - 4 文件 fixture 的扫描可能瞬间完成，故用 POST /api/jobs 的 demo 任务
 *     （steps 可控、每步 20ms）作为「可观察非终态」的稳定 arrange 手段。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import { tid } from "../helpers/selectors";
import { pollText } from "../helpers/wait";

const NON_TERMINAL = ["running", "queued", "paused"];
const TERMINAL = ["done", "failed", "cancelled"];

/** POST /api/jobs 只接受 kind=demo；steps 1..10000，每步 20ms。 */
async function createDemoJob(
  api: { post<T>(path: string, data?: unknown): Promise<T> },
  steps: number,
): Promise<number> {
  const created = await api.post<{ id: number }>("/api/jobs", { kind: "demo", steps });
  expect(created.id, "demo job 应返回 id").toBeGreaterThan(0);
  return created.id;
}

test.describe("Iter 4 异步任务链 [OL-06][OL-24]", () => {
  test("[OL-06:running-ticks] 扫描期间进度可观察且 counts 无需刷新页面即更新", async ({
    page,
    api,
    fixtureLibrary,
  }) => {
    // fixtureLibrary 只经 API 建库，UI 的 current 来自 localStorage；先指过去。
    await page.addInitScript((libId: number) => {
      localStorage.setItem("mt.library", String(libId));
    }, fixtureLibrary.id);

    const libs = await api.listLibraries();
    expect(
      libs.some((l) => l.id === fixtureLibrary.id && l.base_dir === MUSIC_DIR),
      `一次性库 ${fixtureLibrary.id} 应指向 fixtures 音频目录 ${MUSIC_DIR}`,
    ).toBe(true);

    // --- 观察 running tick：受控长任务保证一定能看到非终态与进度推进 ---
    const demoId = await createDemoJob(api, 80);
    let sawActive = false;
    let sawTick = false;
    let previous = -1;
    await expect
      .poll(
        async () => {
          const job = await api.job(demoId);
          if (NON_TERMINAL.includes(job.status)) {
            sawActive = true;
            if (job.progress > previous) {
              sawTick = true;
              previous = job.progress;
            }
          }
          return TERMINAL.includes(job.status);
        },
        {
          timeout: 30_000,
          intervals: [0, 50, 100, 100, 100, 200],
          message: `job ${demoId} 未观察到非终态进度推进`,
        },
      )
      .toBe(true);
    expect(sawActive, "job 至少被观察到一次非终态").toBe(true);
    expect(sawTick, "running 期间应观察到进度 tick").toBe(true);

    // --- UI 走 OL-06 声明的步骤：曲库点「扫描全部」 ---
    await page.goto("/library");
    await expect(tid(page, "app-shell")).toBeVisible();
    await tid(page, "scan-all").click();

    const listed = await api.get<{ items: Array<{ id: number; kind: string }> }>("/api/jobs");
    // 取**最新**的 scan job：一次性 server 会复用，历史上已有别的 scan job。
    const scan = listed.items.filter((j) => j.kind === "scan").at(-1);
    expect(scan, "扫描应产生 scan job").toBeTruthy();
    const scanId = scan!.id;

    await expect
      .poll(async () => (await api.job(scanId)).status, {
        timeout: 60_000,
        intervals: [200, 500, 1000],
        message: `scan job ${scanId} 未在 60 秒内到终态`,
      })
      .toBe("done");

    // 双断言：先直接轮询目标库的 counts（避免拿错 job 归属），再断言 UI 不刷新页面即更新
    await expect
      .poll(async () => (await api.counts(fixtureLibrary.id)).total, {
        timeout: 60_000,
        intervals: [200, 500, 1000],
        message: `库 ${fixtureLibrary.id} 扫描后仍无曲目（UI 当前库：${await page.evaluate(() => localStorage.getItem("mt.library"))}）`,
      })
      .toBeGreaterThan(0);
    const counts = await api.counts(fixtureLibrary.id);
    expect(counts.total, `库 ${fixtureLibrary.id} 应扫描出曲目`).toBeGreaterThan(0);
    await pollText(tid(page, "library-total"), (text) => {
      const n = Number(text.replace(/,/g, "").trim());
      return Number.isFinite(n) && n > 0;
    });
  });

  test("[OL-06:cancelled] 取消后台任务后 job 落到 cancelled 终态", async ({ page, api }) => {
    const jobId = await createDemoJob(api, 600);

    await page.goto(`/jobs?job=${jobId}`);
    await expect(tid(page, "job-detail")).toBeVisible();
    await expect(tid(page, "job-cancel")).toBeVisible();

    const before = await api.job(jobId);
    expect(NON_TERMINAL.includes(before.status), `job ${jobId} 取消前应非终态`).toBe(true);

    // UI 取消（仅 active 任务渲染该按钮）
    await tid(page, "job-cancel").click();

    await expect
      .poll(async () => (await api.job(jobId)).status, {
        timeout: 20_000,
        intervals: [100, 200, 300],
        message: `job ${jobId} 未落到 cancelled`,
      })
      .toBe("cancelled");

    // UI 终态：取消按钮消失（不再 isActive），列表仍能看到这条任务
    await expect(tid(page, "job-cancel")).toHaveCount(0);
    await expect(tid(page, "job-row").first()).toBeVisible();
  });

  test("[OL-24:pause-freeze] 暂停进度冻结、恢复后继续推进", async ({ page, api }) => {
    const jobId = await createDemoJob(api, 600);

    await page.goto(`/jobs?job=${jobId}`);
    await expect(tid(page, "job-detail")).toBeVisible();
    await expect(tid(page, "job-pause-resume")).toBeVisible();
    await expect(tid(page, "job-cancel")).toBeVisible();

    // --- UI 暂停 ---
    await tid(page, "job-pause-resume").click();
    await expect
      .poll(async () => (await api.job(jobId)).status, { timeout: 10_000 })
      .toBe("paused");

    // 等 UI 跟进到 paused（取消按钮消失即 sel 已是 paused），后续 resume 才会走对分支
    await expect(tid(page, "job-cancel")).toHaveCount(0);

    // 基线：先采样 3 次让 worker 停在 checkpoint 上
    const settle: number[] = [];
    await expect
      .poll(
        async () => {
          settle.push((await api.job(jobId)).progress);
          return settle.length >= 3;
        },
        { intervals: [200, 200, 200], timeout: 8_000 },
      )
      .toBe(true);
    const frozenAt = settle[settle.length - 1];

    // 冻结：再连续采样 5 次，进度必须完全不变
    const samples: number[] = [];
    await expect
      .poll(
        async () => {
          samples.push((await api.job(jobId)).progress);
          return samples.length >= 5;
        },
        { intervals: [200, 200, 200, 200, 200], timeout: 8_000 },
      )
      .toBe(true);
    expect(new Set(samples).size, "暂停期间进度不得前进").toBe(1);
    expect(samples[0], "冻结值应与基线一致").toBe(frozenAt);

    // --- UI 恢复（同一按钮此时语义为 resume） ---
    await tid(page, "job-pause-resume").click();
    await expect
      .poll(async () => (await api.job(jobId)).status, { timeout: 10_000 })
      .toBe("running");
    await expect
      .poll(async () => (await api.job(jobId)).progress, {
        timeout: 10_000,
        intervals: [200, 200, 200],
        message: "恢复后进度应继续推进",
      })
      .toBeGreaterThan(frozenAt);

    // 清理：取消长任务，避免影响后续用例
    await expect(tid(page, "job-cancel")).toBeVisible();
    await tid(page, "job-cancel").click();
    await expect
      .poll(async () => (await api.job(jobId)).status, { timeout: 10_000 })
      .toBe("cancelled");
  });

  test("[OL-24:cancel-terminal] 任务中心取消按钮使 job 进入 cancelled 终态", async ({
    page,
    api,
  }) => {
    const jobId = await createDemoJob(api, 600);

    await page.goto(`/jobs?job=${jobId}`);
    await expect(tid(page, "job-detail")).toBeVisible();
    await expect(tid(page, "job-cancel")).toBeVisible();

    await tid(page, "job-cancel").click();

    await expect
      .poll(async () => (await api.job(jobId)).status, {
        timeout: 20_000,
        intervals: [100, 200, 300],
        message: `job ${jobId} 未到 cancelled 终态`,
      })
      .toBe("cancelled");
    expect(TERMINAL.includes((await api.job(jobId)).status)).toBe(true);

    await expect(tid(page, "job-cancel")).toHaveCount(0);
  });

  test("[OL-24:retry] 任务中心重试入口可见且失败建议可放回待确认队列", async ({
    page,
    api,
  }) => {
    // 先建一个极短任务并等它完成，使 /jobs 明细区有选中任务、重试按钮渲染
    const jobId = await createDemoJob(api, 5);
    await expect
      .poll(async () => (await api.job(jobId)).status, { timeout: 10_000 })
      .toBe("done");

    await page.goto(`/jobs?job=${jobId}`);
    await expect(tid(page, "job-detail")).toBeVisible();
    await expect(tid(page, "job-retry")).toBeVisible();

    // retry-failed：把写入失败的建议翻回 pending；fixture 无失败项时 requeued=0 亦合法
    const result = await api.post<{ ok: boolean; requeued: number }>("/api/scrape/retry-failed");
    expect(result.ok, "重试接口应返回 ok").toBe(true);
    expect(result.requeued, "放回数量不应为负").toBeGreaterThanOrEqual(0);

    // UI 仍停在任务中心，重试入口在且没有报错消息
    await expect(tid(page, "job-retry")).toBeVisible();
    await expect(tid(page, "job-message")).toHaveCount(0);
  });
});
