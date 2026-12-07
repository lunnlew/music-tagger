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

  // #639：前一块写成功、后一块 500 时，界面必须承认「已经写了 K 首」。
  // 只报一句 HTTP 状态会让用户以为什么都没发生，去重跑一遍——而重跑会在
  // append-only 的 tag_version 上再写一份。这里的 K 必须等于真实发出的 patch 数。
  //
  // #671：第一批里混入 1 首「无建议」的曲目（真实库里很常见），于是
  // 「已返回 10 首」≠「已写入 9 首」——只有前者被数进消息就是 #639 要消灭的谎报。
  // 同一用例顺带钉住「部分写入后列表必须刷新」（catch 里的 invalidateQueries）。
  test("[OL-20:batch-partial-failure] 第 2 批 500 时消息保留已写入数与失败原因", async ({ page, api }) => {
    const dir = `e2e-scrape-partial-${Date.now()}`;
    const root = path.join(MUSIC_DIR, dir);
    fs.mkdirSync(root, { recursive: true });
    for (let i = 0; i < 12; i += 1) {
      fs.copyFileSync(
        path.join(MUSIC_DIR, "alpha01.flac"),
        path.join(root, `track-${String(i).padStart(2, "0")}.flac`),
      );
    }
    const lib = await api.createLibrary(`e2e-partial-${Date.now()}`, root);
    try {
      const scan = await api.scan(lib.id);
      await expect
        .poll(async () => (await api.job(scan.job_id!)).status, { timeout: 90_000, intervals: [400, 800, 1200] })
        .toBe("done");

      let batches = 0;
      const patched: number[] = [];
      // 第一批的第一首故意不给建议（服务端 `ok:true, proposals: []`）：
      // 它算「已处理」但不算「已写入」，用来区分 applied 与 processed。
      let skippedId: number | null = null;
      await page.route("**/api/scrape/batch", async (route) => {
        batches += 1;
        const body = (await route.request().postDataJSON()) as BatchBody;
        if (batches >= 2) {
          await route.fulfill({
            status: 500,
            contentType: "application/json",
            body: JSON.stringify({ error: "boom" }),
          });
          return;
        }
        skippedId = body.track_ids[0];
        await route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify({
            limit: MAX_PER_BATCH,
            items: body.track_ids.map((id) => ({
              track_id: id,
              ok: true,
              score: 0.95,
              reason: null,
              proposals:
                id === skippedId
                  ? []
                  : [{ field: "title", from: null, to: `Scraped ${id}`, source: "MusicBrainz" }],
            })),
          }),
        });
      });
      await page.route("**/api/patches", async (route) => {
        const body = (await route.request().postDataJSON()) as { track_id: number };
        patched.push(body.track_id);
        await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ ok: true }) });
      });

      // 列表刷新 oracle：只数 `/api/tracks` 的 GET（列表查询被 invalidate 后会重拉）。
      // 默认 QueryClient 关掉了 refetchOnWindowFocus、也没有定时重拉，所以
      // 「失败消息之后又出现一次 GET /api/tracks」只可能来自 catch 里的失效。
      const trackGets: string[] = [];
      page.on("request", (req) => {
        if (req.method() !== "GET") return;
        if (new URL(req.url()).pathname !== "/api/tracks") return;
        trackGets.push(req.url());
      });

      await page.addInitScript((id) => localStorage.setItem("mt.library", String(id)), lib.id);
      await page.goto("/library");
      await expectShell(page);
      await tid(page, "select-all").click();
      await expect(tid(page, "library-selected")).toHaveText("12");
      const getsBeforeRun = trackGets.length;
      await tid(page, "batch-scrape").click();
      await tid(page, "dlg-confirm").click();

      const msg = tid(page, "batch-msg");
      // 失败原因必须在，已写入数也必须在，且数字与真实 patch 数一致。
      await expect(msg).toContainText("批量刮削失败：HTTP 500", { timeout: 30_000 });
      // K 必须等于真实发出的 patch 数（第一批 10 首里有 1 首无建议 ⇒ 9），
      // 不是「服务端返回了多少首」。
      await expect(msg).toContainText("已刮削 9 首");
      await expect(msg).toContainText("已处理 10 首");
      expect(patched.length, "9 条有建议的曲目必须真的写入，统计才有意义").toBe(9);
      expect(skippedId, "第 1 批应有一首无建议的曲目").not.toBeNull();
      expect(patched, "无建议的曲目不得被算进已写入").not.toContain(skippedId!);
      // 部分写入已经落库：列表查询必须被重新拉取，否则界面停在失败前的旧数据上。
      await expect
        .poll(() => trackGets.length, { timeout: 10_000, message: "失败后应重新拉取曲目列表" })
        .toBeGreaterThan(getsBeforeRun);
      // 进度条照旧收掉，数字留在消息里。
      await expect(tid(page, "batch-scrape-progress")).toHaveCount(0);
    } finally {
      await api.deleteLibrary(lib.id);
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  // #639 验收 3：第一块就失败时不能出现「已刮削 0 首」这种噪音——那时库里没有任何改动，
  // 消息应当只有失败原因。
  test("[OL-20:batch-first-failure] 第 1 批 500 时消息只有失败原因，不含已刮削 0 首", async ({ page, api }) => {
    const dir = `e2e-scrape-firstfail-${Date.now()}`;
    const root = path.join(MUSIC_DIR, dir);
    fs.mkdirSync(root, { recursive: true });
    for (let i = 0; i < 12; i += 1) {
      fs.copyFileSync(
        path.join(MUSIC_DIR, "alpha01.flac"),
        path.join(root, `track-${String(i).padStart(2, "0")}.flac`),
      );
    }
    const lib = await api.createLibrary(`e2e-firstfail-${Date.now()}`, root);
    try {
      const scan = await api.scan(lib.id);
      await expect
        .poll(async () => (await api.job(scan.job_id!)).status, { timeout: 90_000, intervals: [400, 800, 1200] })
        .toBe("done");

      const patched: number[] = [];
      await page.route("**/api/scrape/batch", async (route) => {
        await route.fulfill({
          status: 500,
          contentType: "application/json",
          body: JSON.stringify({ error: "boom" }),
        });
      });
      await page.route("**/api/patches", async (route) => {
        const body = (await route.request().postDataJSON()) as { track_id: number };
        patched.push(body.track_id);
        await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ ok: true }) });
      });

      await page.addInitScript((id) => localStorage.setItem("mt.library", String(id)), lib.id);
      await page.goto("/library");
      await expectShell(page);
      await tid(page, "select-all").click();
      await expect(tid(page, "library-selected")).toHaveText("12");
      await tid(page, "batch-scrape").click();
      await tid(page, "dlg-confirm").click();

      const msg = tid(page, "batch-msg");
      await expect(msg).toContainText("批量刮削失败：HTTP 500", { timeout: 30_000 });
      await expect(msg).not.toContainText("已刮削");
      expect(patched.length, "第一块就失败时不应有任何写入").toBe(0);
    } finally {
      await api.deleteLibrary(lib.id);
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  // #661 R1（用户可见）：批量「写入文件」的预览弹窗把内部字段 key 直接摆给用户看
  // （`title: 旧标题 → 新标题`）。修法是把字段标签表抽成唯一来源、预览文案走纯函数；
  // 这里钉住**用户真正看到的那一行**：出现「标题/专辑」，不出现 `title:` / `album:`。
  test("[OL-16:write-preview-labels] 写盘预览显示字段标签，不显示内部 key", async ({ page, api }) => {
    const dir = `e2e-write-labels-${Date.now()}`;
    const root = path.join(MUSIC_DIR, dir);
    fs.mkdirSync(root, { recursive: true });
    for (let i = 0; i < 2; i += 1) {
      fs.copyFileSync(path.join(MUSIC_DIR, "alpha01.flac"), path.join(root, `track-0${i}.flac`));
    }
    const lib = await api.createLibrary(`e2e-write-labels-${Date.now()}`, root);
    try {
      const scan = await api.scan(lib.id);
      await expect
        .poll(async () => (await api.job(scan.job_id!)).status, { timeout: 90_000, intervals: [400, 800, 1200] })
        .toBe("done");

      // 打桩：预演只回两条改动（标题 + 专辑），一个字节都不写盘。
      await page.route("**/api/write-file/preview", (route) =>
        route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify({
            selected: 2,
            will_change: 2,
            total_changes: 4,
            items: [
              {
                track_id: 1,
                status: "pending_write",
                pending_write: true,
                changes: [
                  { field: "title", from: "旧标题", to: "新标题" },
                  { field: "album", from: "旧专辑", to: "新专辑" },
                ],
              },
            ],
          }),
        }),
      );

      await page.addInitScript((id) => localStorage.setItem("mt.library", String(id)), lib.id);
      await page.goto("/library");
      await expectShell(page);
      await tid(page, "select-all").click();
      await expect(tid(page, "library-selected")).toHaveText("2");
      await tid(page, "batch-write-files").click();

      const dialog = page.getByRole("dialog");
      await expect(dialog).toBeVisible();
      await expect(dialog).toContainText("标题: 旧标题 → 新标题");
      await expect(dialog).toContainText("专辑: 旧专辑 → 新专辑");
      // 反例：把 BatchBar 的 changeLines(...) 换回 `${ch.field}: …` 时，这两条必须红。
      await expect(dialog).not.toContainText("title:");
      await expect(dialog).not.toContainText("album:");
      await tid(page, "dlg-cancel").click();
      await expect(dialog).toHaveCount(0);
    } finally {
      await api.deleteLibrary(lib.id);
      fs.rmSync(root, { recursive: true, force: true });
    }
  });
});
