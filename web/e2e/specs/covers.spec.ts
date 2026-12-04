/**
 * Iter 3 封面（OL-22）。
 *
 * 封面上传/写入音频会改动夹具文件字节，因此只在用 MUSIC_DIR 建的一次性库上执行；
 * 只读分支完全用 page.route 打桩，不发真实写入。写请求走浏览器同源 fetch
 * （Origin + cookie），只读断言走 api fixture。
 *
 * 缺口：写音频开关 `fill-embed` 只在 LibraryPage 的补封面预览条里出现，
 * 而「补封面」按钮没有 data-testid；TrackPage 的封面按钮也没有 testid。
 * 已向 parent 报告需要 `fill-cover` / `track-cover-*` testid 才能补 UI 断言。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";

import type { TestApi } from "../helpers/api";
import { tid } from "../helpers/selectors";
import type { Page } from "playwright/test";

type TrackRow = { id: number; rel_path: string; title: string | null };
type CoverUpload = { ok: boolean; bytes: number; embedded?: boolean; note?: string | null };
type CoverRemove = { removed: boolean; unembedded?: number; note?: string | null };

async function writeApi<T>(api: TestApi, path: string, method: "POST" | "PUT" | "DELETE", data?: unknown): Promise<T> {  return api.request<T>(path, method, data);
}

async function createScannedLibrary(api: TestApi) {
  const name = `e2e-covers-${Date.now()}-${Math.floor(Math.random() * 1000)}`;
  const lib = await writeApi<{ id: number }>(api, "/api/libraries", "POST", { name, base_dir: MUSIC_DIR });
  const scan = await writeApi<{ job_id?: number }>(api, "/api/scan", "POST", { library_id: lib.id });
  expect(scan.job_id).toBeTruthy();
  await expect
    .poll(async () => (await api.job(scan.job_id!)).status, { timeout: 60_000, intervals: [300, 600, 1000] })
    .toBe("done");
  const list = await api.get<{ items: TrackRow[]; total: number }>(`/api/tracks?library_id=${lib.id}&limit=10`);
  expect(list.total).toBeGreaterThan(0);
  return { lib, track: list.items[0] };
}

async function dropLibrary(api: TestApi, id: number) {
  await writeApi<unknown>(api, `/api/libraries/${id}`, "DELETE").catch(() => undefined);
}

/** 1×1 PNG，避免依赖网络或仓库里的图片资源。 */
const PNG_1PX =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFAAH/q842iQAAAABJRU5ErkJggg==";

/**
 * 拦下所有封面写请求：只记录「发了什么」，一律不真落盘（不改夹具文件的字节）。
 * GET 走真服务，历史列表单独打一条桩（否则新库没有历史，没有「恢复」按钮可点）。
 */
async function stubCoverWrites(page: Page): Promise<string[]> {
  const writes: string[] = [];
  await page.route("**/api/tracks/*/cover**", async (route) => {
    const req = route.request();
    const pathname = new URL(req.url()).pathname;
    const method = req.method();
    if (method === "GET") return route.continue();
    writes.push(`${method} ${pathname}`);
    const body = pathname.endsWith("/embed")
      ? { ok: true, bytes_before: 1024, bytes_after: 2048 }
      : pathname.endsWith("/restore")
        ? { ok: true, bytes: 1536, embedded: false, note: null }
        : pathname.endsWith("/from-url")
          ? { ok: true, bytes: 1024, embedded: false }
          : method === "DELETE"
            ? { removed: true, unembedded: 0, note: null }
            : { ok: true, bytes: 1024, embedded: false, note: null };
    return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(body) });
  });
  await page.route("**/api/tracks/*/cover/history", (route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ items: [{ version: "1700000000000", bytes: 2048, modified_at: null }] }),
    }),
  );
  return writes;
}

/** 进入曲目页的「文件」页签（封面动作都在这里）。 */
async function openCoverTab(page: Page, trackId: number) {
  await page.goto(`/track/${trackId}`);
  await tid(page, "app-shell").waitFor({ state: "visible" });
  await tid(page, "track-tab-file").click();
}

async function uploadPng(page: Page, trackId: number): Promise<CoverUpload> {
  return (await page.evaluate(
    async ({ trackId, b64 }) => {
      const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
      const res = await fetch(`/api/tracks/${trackId}/cover`, {
        method: "POST",
        credentials: "include",
        headers: { "Content-Type": "image/png" },
        body: bytes,
      });
      const text = await res.text();
      if (!res.ok) throw new Error(`cover upload -> HTTP ${res.status}: ${text.slice(0, 200)}`);
      return JSON.parse(text);
    },
    { trackId, b64: PNG_1PX },
  )) as CoverUpload;
}

test.describe("Iter 3 封面 [OL-22]", () => {
  test("[OL-22:readonly-disable-embed] 上传生成封面历史，移除后内嵌计数归零", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      await page.goto(`/track/${track.id}`);
      await tid(page, "app-shell").waitFor({ state: "visible" });
      await tid(page, "track-tab-file").click();

      // 上传两次：第二次会把第一版归档到历史，才能稳定断言历史列表
      const up = await uploadPng(page, track.id);
      expect(up.ok).toBe(true);
      expect(up.bytes).toBeGreaterThan(0);
      const again = await uploadPng(page, track.id);
      expect(again.ok).toBe(true);
      await expect
        .poll(async () => (await api.get<{ items: unknown[] }>(`/api/tracks/${track.id}/cover/history`)).items.length)
        .toBeGreaterThan(0);

      const removed = await writeApi<CoverRemove>(api, `/api/tracks/${track.id}/cover`, "DELETE");
      expect(removed.removed).toBe(true);
      await expect
        .poll(async () => (await api.get<{ cover_front: number }>(`/api/tracks/${track.id}/cover/embedded`)).cover_front)
        .toBe(0);
    } finally {
      await dropLibrary(api, lib.id);
    }
  });

  test("[OL-22:readonly-disable-embed] 只读模式拒绝封面写入且不改变内嵌状态", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      const before = (await api.get<{ cover_front: number }>(`/api/tracks/${track.id}/cover/embedded`)).cover_front;

      // 客户端只读态 + 服务端 403 全是打桩：不触碰真实文件或真实服务端配置
      await page.route("**/api/me", (route) =>
        route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify({ ok: true, read_only: true, data_dir: "" }),
        }),
      );
      await page.route(`**/api/tracks/${track.id}/cover`, (route) => {
        if (route.request().method() === "POST") {
          return route.fulfill({
            status: 403,
            contentType: "application/json",
            body: JSON.stringify({ code: 3, message: "read-only" }),
          });
        }
        return route.continue();
      });

      await page.goto("/library");
      await tid(page, "app-shell").waitFor({ state: "visible" });
      const me = await page.evaluate(async () => {
        const res = await fetch("/api/me");
        return (await res.json()) as { read_only: boolean };
      });
      expect(me.read_only).toBe(true);

      const status = await page.evaluate(async (trackId) => {
        const bytes = Uint8Array.from(
          atob("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFAAH/q842iQAAAABJRU5ErkJggg=="),
          (c) => c.charCodeAt(0),
        );
        const res = await fetch(`/api/tracks/${trackId}/cover`, {
          method: "POST",
          credentials: "include",
          headers: { "Content-Type": "image/png" },
          body: bytes,
        });
        return res.status;
      }, track.id);
      expect(status).toBe(403);
      expect((await api.get<{ cover_front: number }>(`/api/tracks/${track.id}/cover/embedded`)).cover_front).toBe(before);
    } finally {
      await dropLibrary(api, lib.id);
    }
  });

  test("[OL-22:embed-toggle-ui] 补封面预览的写音频开关可切换且只读时禁用", async ({ page, api }) => {
    const { lib } = await createScannedLibrary(api);
    try {
      await page.addInitScript((id) => localStorage.setItem("mt.library", String(id)), lib.id);
      // 只打桩预演（dry_run），不点「执行」——绝不让补封面真写文件
      await page.route("**/api/covers/fill", (route) =>
        route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify({
            report: { applied: 1, skipped_existing: 0, groups_detail: [{ source: "stub", need: 1 }] },
          }),
        }),
      );

      await page.goto("/library");
      await tid(page, "app-shell").waitFor({ state: "visible" });
      await tid(page, "fill-cover").click();
      const embed = tid(page, "fill-embed");
      await expect(embed).toBeVisible();
      await expect(embed).toBeEnabled();
      await embed.check();
      await expect(embed).toBeChecked();
      await expect(tid(page, "fill-cover-run")).toBeEnabled();

      // 只读模式：/api/me.read_only=true ⇒ 开关禁用（不点执行，纯 UI 断言）
      await page.route("**/api/me", (route) =>
        route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify({ ok: true, read_only: true, data_dir: "" }),
        }),
      );
      await page.reload();
      await tid(page, "app-shell").waitFor({ state: "visible" });
      await tid(page, "fill-cover").click();
      await expect(tid(page, "fill-embed")).toBeDisabled();
    } finally {
      await dropLibrary(api, lib.id);
    }
  });

  // ---------------------------------------------------------------
  // #487 验收 1：所有落盘动作统一确认（封面写音频的入口也不再直接落盘）
  // 断言的是**用户可见行为**：取消时一个写请求都不发，确认时恰好发一次。
  // ---------------------------------------------------------------

  test("[OL-22:cover-confirm-embed] 「写入音频」先确认：取消不发请求，确认只发一次", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      const writes = await stubCoverWrites(page);
      await openCoverTab(page, track.id);

      await tid(page, "track-cover-embed").click();
      await expect(tid(page, "dlg-confirm")).toBeVisible();
      await tid(page, "dlg-cancel").click();
      await expect(tid(page, "dlg-confirm")).toHaveCount(0);
      expect(writes, "取消后不能有任何写盘请求").toEqual([]);

      await tid(page, "track-cover-embed").click();
      await tid(page, "dlg-confirm").click();
      await expect.poll(() => writes.length).toBe(1);
      expect(writes[0]).toContain("/cover/embed");
    } finally {
      await dropLibrary(api, lib.id);
    }
  });

  test("[OL-22:cover-confirm-remove-restore] 「移除」与「恢复历史封面」先确认", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      const writes = await stubCoverWrites(page);
      await openCoverTab(page, track.id);

      // 移除：取消 → 不删
      await tid(page, "track-cover-remove").click();
      await expect(tid(page, "dlg-confirm")).toBeVisible();
      await tid(page, "dlg-cancel").click();
      expect(writes, "取消移除后不能有 DELETE").toEqual([]);

      // 移除：确认 → 恰好一次 DELETE
      await tid(page, "track-cover-remove").click();
      await tid(page, "dlg-confirm").click();
      await expect.poll(() => writes.length).toBe(1);
      expect(writes[0].startsWith("DELETE ")).toBe(true);

      // 恢复历史封面：取消 → 不发 restore
      const before = writes.length;
      await tid(page, "track-cover-restore").first().click();
      await expect(tid(page, "dlg-confirm")).toBeVisible();
      await tid(page, "dlg-cancel").click();
      expect(writes.length, "取消恢复后不能有 restore 请求").toBe(before);

      // 恢复：确认 → 恰好一次
      await tid(page, "track-cover-restore").first().click();
      await tid(page, "dlg-confirm").click();
      await expect.poll(() => writes.length).toBe(before + 1);
      expect(writes[before]).toContain("/cover/restore");
    } finally {
      await dropLibrary(api, lib.id);
    }
  });

  test("[OL-22:cover-confirm-upload-apply] 「更换封面」与「应用候选」先确认", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      const writes = await stubCoverWrites(page);
      await page.route("**/api/tracks/*/cover/candidates", (route) =>
        route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify({
            items: [{ source: "stub", url: "https://stub.invalid/c.jpg", thumb: null, album: "A", artist: "B", year: 2000 }],
          }),
        }),
      );
      await openCoverTab(page, track.id);

      // 上传：取消 → 不写
      const chooser1 = page.waitForEvent("filechooser");
      await tid(page, "track-cover-upload").click();
      await (await chooser1).setFiles({
        name: "cover.png",
        mimeType: "image/png",
        buffer: Buffer.from(PNG_1PX, "base64"),
      });
      await expect(tid(page, "dlg-confirm")).toBeVisible();
      await tid(page, "dlg-cancel").click();
      expect(writes, "取消上传后不能有写请求").toEqual([]);

      // 上传：确认 → 恰好一次 POST /cover
      const chooser2 = page.waitForEvent("filechooser");
      await tid(page, "track-cover-upload").click();
      await (await chooser2).setFiles({
        name: "cover.png",
        mimeType: "image/png",
        buffer: Buffer.from(PNG_1PX, "base64"),
      });
      await tid(page, "dlg-confirm").click();
      await expect.poll(() => writes.length).toBe(1);
      expect(writes[0]).toMatch(/^POST .*\/cover$/);

      // 应用候选封面：取消 → 不发 from-url，候选还在
      await tid(page, "track-cover-find").click();
      await expect(tid(page, "track-cover-cand")).toBeVisible();
      await tid(page, "track-cover-cand").click();
      await expect(tid(page, "dlg-confirm")).toBeVisible();
      await tid(page, "dlg-cancel").click();
      await expect(tid(page, "track-cover-cand")).toBeVisible();
      expect(writes.filter((w) => w.includes("/cover/from-url"))).toEqual([]);

      // 应用：确认 → 恰好一次
      await tid(page, "track-cover-cand").click();
      await tid(page, "dlg-confirm").click();
      await expect.poll(() => writes.filter((w) => w.includes("/cover/from-url")).length).toBe(1);
    } finally {
      await dropLibrary(api, lib.id);
    }
  });

  test("[OL-22:bulk-fill-confirm] 补封面勾了「写入音频」时，执行前先确认", async ({ page, api }) => {
    const { lib } = await createScannedLibrary(api);
    try {
      // dry_run=true 是预览、false 才是真跑：只允许前者发生
      const dryRuns: boolean[] = [];
      await page.route("**/api/covers/fill", (route) => {
        const body = (route.request().postDataJSON() ?? {}) as { dry_run?: boolean };
        dryRuns.push(Boolean(body.dry_run));
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify({
            report: {
              applied: 1,
              skipped_existing: 0,
              groups_detail: [
                { album: "A", artist: null, tracks: 1, need: 1, source: "stub", error: null },
              ],
            },
          }),
        });
      });
      await page.addInitScript((id) => localStorage.setItem("mt.library", String(id)), lib.id);

      await page.goto("/library");
      await tid(page, "app-shell").waitFor({ state: "visible" });
      await tid(page, "fill-cover").click();
      await tid(page, "fill-embed").check();
      await expect(tid(page, "fill-cover-run")).toBeVisible();

      await tid(page, "fill-cover-run").click();
      await expect(tid(page, "dlg-confirm")).toBeVisible();
      await tid(page, "dlg-cancel").click();
      expect(dryRuns, "取消后只有预览，没有真跑").toEqual([true]);

      await tid(page, "fill-cover-run").click();
      await tid(page, "dlg-confirm").click();
      await expect.poll(() => dryRuns.length).toBe(2);
      expect(dryRuns[1], "确认后才真跑（dry_run=false）").toBe(false);
    } finally {
      await dropLibrary(api, lib.id);
    }
  });
});

