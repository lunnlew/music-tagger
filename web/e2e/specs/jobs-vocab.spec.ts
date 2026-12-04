/**
 * 任务中心的指标口径必须跟**后端 payload 的字段**一一对应（#512 第 3 条 / #481 验收 2）。
 *
 * `write-file` 的报告是 `{written, noop, skipped, failed}`，`trash-purge` 的是
 * `{purged, errors[]}`。两者曾经被并进刮削/整理的口径里：
 * 「写入失败」显示成「没找到」，刚清完 3 首四格全是「无结果」而右栏明细又有数。
 *
 * 这里用打桩的任务列表驱动真实页面（不改后端），断言用户看到的是哪套词。
 * 选择器只用 data-testid 与 `.jobs-stats` / `.jobs-lead` 这些外壳已有的钩子。
 */
import { test, expect } from "../fixtures";
import { tid } from "../helpers/selectors";

/** 一条已完成任务的形状（与 /api/jobs 的 JobRow 对齐）。 */
type StubJob = {
  id: number;
  kind: string;
  status: string;
  progress: number;
  total: number;
  error: string | null;
  created_at: number;
  payload: string | null;
};

const job = (id: number, kind: string, payload: Record<string, unknown>): StubJob => ({
  id,
  kind,
  status: "done",
  progress: 4,
  total: 4,
  error: null,
  created_at: 1_700_000_000 + id,
  payload: JSON.stringify(payload),
});

/** 打开 /jobs 并让任务列表返回给定的几条任务。 */
async function stubJobs(page: import("playwright/test").Page, items: StubJob[]) {
  const jobsPattern = "**/api/jobs";
  await page.route(jobsPattern, (route) => {
    if (route.request().method() !== "GET") return route.fallback();
    return route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ items }),
    });
  });
  await page.goto("/jobs");
  await tid(page, "app-shell").waitFor({ state: "visible" });
  return jobsPattern;
}

test.describe("#512 任务中心口径对齐 payload", () => {
  test("[OL-24:lead-organize] 整理任务不再自称「不会改动音频文件」", async ({ page }) => {
    // issue #512 只点名 write-file / trash-purge；整理（真的移动/改名）是同一条兜底文案的另一处假话
    const stub = job(9104, "organize-apply", { moved: 5, skipped: 1, failed: 0, conflicts: 0 });
    const jobsPattern = await stubJobs(page, [stub]);

    const lead = page.locator(".jobs-lead");
    await expect(lead).not.toContainText(/不会改动你的音频文件/);
    await expect(lead).toContainText(/移动|改名/);

    await page.unroute(jobsPattern);
  });

  test("[OL-24:empty-note-cover] 补封面任务运行时，摘要与空态说明都不能说「不改音频文件」", async ({
    page,
  }) => {
    // 验证 r3 的阻塞项：running 且没有 payload → 右栏是空态说明。
    // 勾了「写入音频」的补封面会刷盘，同屏两句话必须一致（都说会改，或都说不会）。
    const stub: StubJob = {
      id: 9105,
      kind: "cover-fill",
      status: "running",
      progress: 0,
      total: 4,
      error: null,
      created_at: 1_700_000_200,
      payload: null,
    };
    const jobsPattern = await stubJobs(page, [stub]);

    const note = page.locator(".shell-empty .d");
    await expect(note).toBeVisible();
    await expect(note).not.toContainText(/不会改动你的音频文件/);
    await expect(page.locator(".jobs-lead")).not.toContainText(/不会改动你的音频文件/);

    await page.unroute(jobsPattern);
  });

  test("[OL-24:ops-no-dash] 取不到数时操作区写「无结果」，不写破折号、也不谎报 0", async ({
    page,
  }) => {
    // 任务行没记总数（total=0），payload 里也没有 failed：两个数都取不到。
    // base 上这里写「这一批 — 首」和「只重试失败的 — 首」（#512 第 2 条）。
    const stub: StubJob = {
      id: 9103,
      kind: "scrape-batch",
      status: "done",
      progress: 0,
      total: 0,
      error: null,
      created_at: 1_700_000_100,
      payload: null,
    };
    const jobsPattern = await stubJobs(page, [stub]);

    const range = page.locator(".ops .range");
    await expect(range).toContainText("这一批");
    await expect(range).not.toContainText("—");
    await expect(range).not.toContainText("0 首");

    // 重试按钮：取不到失败数 → 文案写「无结果」且禁用（不能拿破折号冒充数字）
    const retry = tid(page, "job-retry");
    await expect(retry).toBeVisible();
    await expect(retry).toContainText("无结果");
    await expect(retry).not.toContainText("—");
    await expect(retry).toBeDisabled();

    await page.unroute(jobsPattern);
  });

  test("[OL-24:write-file-vocab] 写文件任务写「写入文件 / 失败」，不写「找到匹配 / 没找到」", async ({
    page,
  }) => {
    // 后端 routes/writefile.rs 的 payload
    const stub = job(9101, "write-file", { written: 4, noop: 1, skipped: 2, failed: 3, errors: [] });
    const jobsPattern = await stubJobs(page, [stub]);

    // 先断言**词表**（base 上这里是刮削那套词：找到匹配 / 没找到），
    // 这样基线红是行为差异，不是「找不到新 testid」。
    const stats = page.locator(".jobs-stats");
    await expect(stats).toContainText("写入文件");
    await expect(stats).not.toContainText("找到匹配");
    await expect(stats).not.toContainText("没找到");

    // 数字取自它自己的 payload 字段
    await expect(tid(page, "job-stat-written")).toHaveText("4");
    await expect(tid(page, "job-stat-noop")).toHaveText("1");
    await expect(tid(page, "job-stat-skipped")).toHaveText("2");
    await expect(tid(page, "job-stat-failed")).toHaveText("3");

    // 右栏明细格（resultItems）也走同一套词：四格都在，一个都不掉
    const cells = page.locator(".jobs-cells");
    await expect(cells).toContainText("写入文件");
    await expect(cells).toContainText("无需改动");
    await expect(cells).toContainText("跳过");
    await expect(cells).toContainText("失败");
    await expect(cells).not.toContainText("找到匹配");

    // 配色按语义：写文件失败那格是 fail 色，不是中性
    await expect(tid(page, "job-stat-failed").locator("..")).toHaveClass(/fail/);

    // 标题不能露出后端 kind 原文（KIND_LABEL 里必须有 write-file）
    await expect(page.locator(".jobs-result h1")).not.toContainText("write-file");
    await expect(page.locator(".jobs-result h1")).toContainText("写入文件");

    // 摘要也不能说「结果只写进数据库，不会改动你的音频文件」——这个任务就是在改音频文件
    await expect(page.locator(".jobs-lead")).not.toContainText(/不会改动你的音频文件/);
    await expect(page.locator(".jobs-lead")).toContainText(/音频文件/);

    await page.unroute(jobsPattern);
  });

  test("[OL-24:trash-purge-vocab] 清理回收站任务写「已清理 / 失败」，四格不再是「无结果」", async ({
    page,
  }) => {
    // 后端 routes/organize.rs 的 trash-purge payload（errors 是字符串列表）
    const stub = job(9102, "trash-purge", { purged: 3, errors: ["music/a.flac: 权限不足"] });
    const jobsPattern = await stubJobs(page, [stub]);

    // 词表先行（base 上 trash-purge 被当成整理：四格是移动/跳过/失败/冲突，且全「无结果」）
    const stats = page.locator(".jobs-stats");
    await expect(stats).toContainText("已清理");
    await expect(stats).not.toContainText("移动");
    await expect(stats).not.toContainText("无结果");

    await expect(tid(page, "job-stat-purged")).toHaveText("3");
    // errors 是列表：明细条数按条数算，不是「无结果」
    await expect(tid(page, "job-stat-errors")).toHaveText("1");

    // 右栏明细：清理任务不能只剩「已清理」，失败那一项掉了就等于把异常藏起来
    const cells = page.locator(".jobs-cells");
    await expect(cells).toContainText("已清理");
    await expect(cells).toContainText("失败");

    // 配色按语义：清理失败那格是 fail 色
    await expect(tid(page, "job-stat-errors").locator("..")).toHaveClass(/fail/);

    // 摘要：清理会真删文件，不能说「不会改动你的音频文件」
    await expect(page.locator(".jobs-lead")).not.toContainText(/不会改动你的音频文件/);

    await page.unroute(jobsPattern);
  });
});
