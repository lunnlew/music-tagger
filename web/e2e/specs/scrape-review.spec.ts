/**
 * #493 验收 1（界面接线）：单曲页查询结果的口径必须写出来。
 *
 * - 低置信建议（本地侧车与现标签不一致等）后端回 `ok=false` 但带 `proposals`：
 *   界面既要显示建议值，也要说明「已进复核，不会自动写入」；
 * - 没进复核（`proposals` 为空）时必须说明「未进复核：<原因>」，不能只留一个空列表。
 *
 * 全部用 page.route 打桩，不依赖外部源与真实刮削；库与曲目仍走一次性夹具库。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import type { TestApi } from "../helpers/api";
import { tid, expectShell } from "../helpers/selectors";

type TrackRow = { id: number; title: string | null };

/** 建一次性库并扫描，返回第一首曲目（用完由调用方删库）。 */
async function scannedTrack(api: TestApi) {
  const name = `e2e-scrape-review-${Date.now()}-${Math.floor(Math.random() * 1000)}`;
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
    const list = await api.get<{ items: TrackRow[]; total: number }>(
      `/api/tracks?library_id=${lib.id}&limit=10`,
    );
    expect(list.total, "一次性库应有夹具曲目").toBeGreaterThan(0);
    return { lib, track: list.items[0] };
  } catch (e) {
    await api.deleteLibrary(lib.id);
    throw e;
  }
}

/** 单曲页的「重新匹配」：POST /api/scrape/propose，打桩后不触达任何外部源。 */
async function stubPropose(
  page: import("playwright/test").Page,
  body: Record<string, unknown>,
) {
  await page.route("**/api/scrape/propose", (route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify(body),
    }),
  );
}

test.describe("#493 复核口径在界面上的解释 [OL-12]", () => {
  test("[OL-12:queued-explained] 低置信建议照常显示，并说明已进复核、不会自动写入", async ({
    page,
    api,
  }) => {
    const { lib, track } = await scannedTrack(api);
    try {
      await stubPropose(page, {
        ok: false,
        score: 0.17,
        reason:
          "本地 .mt.json（用户维护，最高可信）（综合 0.17，分差 0.17）；本地侧车与现标签不一致，按「进复核」处理，不自动写入",
        proposals: [{ field: "title", from: track.title, to: "晚风 (Live)", source: "mt.json" }],
      });

      await page.goto(`/track/${track.id}`);
      await expectShell(page);
      await tid(page, "track-scrape").click();

      // 建议值必须显示：ok=false 不代表「没有建议」
      await expect(tid(page, "track-proposal-title")).toContainText("晚风 (Live)");
      // 口径必须可解释：进复核 + 不自动写入
      const msg = tid(page, "track-scrape-msg");
      await expect(msg).toBeVisible();
      await expect(msg).toContainText("已进复核");
      await expect(msg).toContainText("不会自动写入");
    } finally {
      await api.deleteLibrary(lib.id);
    }
  });

  test("[OL-12:not-queued-explained] 没进复核时写明原因，而不是只留空列表", async ({
    page,
    api,
  }) => {
    const { lib, track } = await scannedTrack(api);
    try {
      await stubPropose(page, {
        ok: false,
        score: 0.41,
        reason: "AcoustID 置信度 41% 低于阈值 85%，已转文本召回；综合分低于采纳下限（margin 0.41）",
        proposals: [],
      });

      await page.goto(`/track/${track.id}`);
      await expectShell(page);
      await tid(page, "track-scrape").click();

      const msg = tid(page, "track-scrape-msg");
      await expect(msg).toBeVisible();
      await expect(msg).toContainText("未进复核");
      await expect(msg).toContainText("低于采纳下限");
      // 空列表仍保留原有的引导语（不是白屏）
      await expect(tid(page, "app-shell")).toBeVisible();
    } finally {
      await api.deleteLibrary(lib.id);
    }
  });
});
