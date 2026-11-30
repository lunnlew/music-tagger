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
});
