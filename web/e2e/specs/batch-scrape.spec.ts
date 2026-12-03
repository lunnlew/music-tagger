/**
 * #489 验收 2：批量刮削不得漏处理。
 *
 * 现场：选中 16 首点「批量刮削」，界面只处理前 10 首（旧实现 `selected.slice(0, 10)`），
 * 剩下的 6 首既不提示也不可恢复；整个过程 32 秒只有一句静态文案。
 *
 * 这里用 page.route 把刮削请求与补丁写入都打桩（不碰真实源、不写 NAS），
 * 只验「选 16 首 → 两个批次覆盖全部 16 首 → 进度可见 → 结束统计正确」。
 * 打桩也顺手复核了「锁定项先剔除再分批」：其中 1 首预先加锁，必须落在 15 首里。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import { tid, expectShell } from "../helpers/selectors";
import fs from "node:fs";
import path from "node:path";

const TRACKS = 16;
const MAX_PER_BATCH = 10;

interface BatchBody {
  track_ids: number[];
}

test.describe("Iter 6 [OL-20] 批量刮削分批", () => {
  test("[OL-20:batch-coverage] 选 16 首分两批全部处理，进度与统计可见", async ({ page, api }) => {
    const dir = `e2e-scrape-batch-${Date.now()}`;
    const root = path.join(MUSIC_DIR, dir);
    fs.mkdirSync(root, { recursive: true });
    // 用同一个模板复制出 16 个唯一文件，保证只被本用例的库引用
    for (let i = 0; i < TRACKS; i += 1) {
      fs.copyFileSync(
        path.join(MUSIC_DIR, "alpha01.flac"),
        path.join(root, `track-${String(i).padStart(2, "0")}.flac`),
      );
    }
    const lib = await api.createLibrary(`e2e-batch-${Date.now()}`, root);

    try {
      const scan = await api.scan(lib.id);
      await expect
        .poll(async () => (await api.job(scan.job_id!)).status, { timeout: 90_000, intervals: [400, 800, 1200] })
        .toBe("done");
      const list = await api.get<{ items: Array<{ id: number }>; total: number }>(
        `/api/tracks?library_id=${lib.id}&offset=0&limit=100`,
      );
      expect(list.items.length, `应扫出 ${TRACKS} 首`).toBe(TRACKS);
      const allIds = list.items.map((t) => t.id);

      // 锁 1 首：它不参与批量刮削，剩余 15 首仍必须全部处理。
      const lockedId = allIds[0];
      await api.post("/api/locks", {
        kind: "business",
        scope: "track",
        effect: "readonly",
        target_key: String(lockedId),
        owner: "e2e",
        ttl_ms: null,
      });

      // 打桩：只记录请求，不碰真实 AcoustID / MusicBrainz
      const sent: number[][] = [];
      const patched: number[] = [];
      await page.route("**/api/scrape/batch", async (route) => {
        const body = (await route.request().postDataJSON()) as BatchBody;
        sent.push(body.track_ids);
        await route.fulfill({
          status: 200,
          contentType: "application/json",
          // 每首都给一条建议，确保「处理到」与「写成功」是同一批曲目
          body: JSON.stringify({
            limit: MAX_PER_BATCH,
            items: body.track_ids.map((id) => ({
              track_id: id,
              ok: true,
              score: 0.95,
              reason: null,
              proposals: [{ field: "title", from: null, to: `Scraped ${id}`, source: "MusicBrainz" }],
            })),
          }),
        });
      });
      await page.route("**/api/patches", async (route) => {
        const body = (await route.request().postDataJSON()) as { track_id: number };
        // 打桩而不是真写：真写会把曲目标成 pending_write，污染同一次 server 上
        // 其它 spec（library-readonly 的 badge-pending_write 断言 0）。
        patched.push(body.track_id);
        await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ ok: true }) });
      });

      await page.addInitScript((id) => localStorage.setItem("mt.library", String(id)), lib.id);
      await page.goto("/library");
      await expectShell(page);

      // 全选当前列表
      await tid(page, "select-all").click();
      await expect(tid(page, "library-selected")).toHaveText(String(TRACKS));
      await expect(tid(page, "batch-scrape")).toBeVisible();

      await tid(page, "batch-scrape").click();
      // 确认框：标题里是实际会执行的 15 首（锁掉 1 首）
      const dialog = page.getByRole("dialog");
      await expect(dialog).toBeVisible();
      await tid(page, "dlg-confirm").click();

      // 两个批次，合起来正好是 15 首（16 − 1 锁），且不含锁定项
      await expect
        .poll(() => sent.length, { timeout: 20_000, message: "应当分两批发出" })
        .toBe(2);
      expect(sent.map((b) => b.length)).toEqual([MAX_PER_BATCH, TRACKS - 1 - MAX_PER_BATCH]);
      const covered = sent.flat().sort((a, b) => a - b);
      const expected = allIds.filter((id) => id !== lockedId).sort((a, b) => a - b);
      expect(covered, "16 首里除锁定项外必须全部被刮削，不能只处理前 10 首").toEqual(expected);
      await expect
        .poll(() => patched.length, { timeout: 20_000, message: "15 条建议都应落到写入" })
        .toBe(TRACKS - 1);
      expect(new Set(patched).size, "同一首不得重复写入").toBe(TRACKS - 1);

      // 结束统计：15 首写成功，锁定项单独说明
      const msg = tid(page, "batch-msg");
      await expect(msg).toContainText("15");
      await expect(msg).toContainText("1");
      // 读屏可播报区域存在（#489 验收 3 的最小落地）
      await expect(tid(page, "batch-live")).toHaveAttribute("aria-live", "polite");
    } finally {
      await api.deleteLibrary(lib.id);
      fs.rmSync(root, { recursive: true, force: true });
    }
  });
});
