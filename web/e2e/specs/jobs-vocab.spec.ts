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

test.describe("#512 任务中心口径对齐 payload", () => {
  test("[OL-24:write-file-vocab] 写文件任务写「写入文件 / 失败」，不写「找到匹配 / 没找到」", async ({
    page,
  }) => {
    // 后端 routes/writefile.rs 的 payload
    const stub = job(9101, "write-file", { written: 4, noop: 1, skipped: 2, failed: 3, errors: [] });
    const jobsPattern = "**/api/jobs";
    await page.route(jobsPattern, (route) => {
      if (route.request().method() !== "GET") return route.fallback();
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ items: [stub] }),
      });
    });

    await page.goto("/jobs");
    await tid(page, "app-shell").waitFor({ state: "visible" });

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
    const jobsPattern = "**/api/jobs";
    await page.route(jobsPattern, (route) => {
      if (route.request().method() !== "GET") return route.fallback();
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ items: [stub] }),
      });
    });

    await page.goto("/jobs");
    await tid(page, "app-shell").waitFor({ state: "visible" });

    // 词表先行（base 上 trash-purge 被当成整理：四格是移动/跳过/失败/冲突，且全「无结果」）
    const stats = page.locator(".jobs-stats");
    await expect(stats).toContainText("已清理");
    await expect(stats).not.toContainText("移动");
    await expect(stats).not.toContainText("无结果");

    await expect(tid(page, "job-stat-purged")).toHaveText("3");
    // errors 是列表：明细条数按条数算，不是「无结果」
    await expect(tid(page, "job-stat-errors")).toHaveText("1");

    // 摘要：清理会真删文件，不能说「不会改动你的音频文件」
    await expect(page.locator(".jobs-lead")).not.toContainText(/不会改动你的音频文件/);

    await page.unroute(jobsPattern);
  });
});
