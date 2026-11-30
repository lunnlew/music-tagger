/**
 * Iter 3 历史回退与整理归档（OL-15 / OL-19）。
 *
 * 危险操作只在用 MUSIC_DIR 建的一次性库上执行；整理归档的移动在 finally
 * 里强制 reverse，避免把夹具文件留在别处。只读断言走 api fixture，
 * 写操作走浏览器同源 fetch（服务端 cookie 写请求要求 Origin）。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import fs from "node:fs";
import path from "node:path";

import type { TestApi } from "../helpers/api";
import { tid } from "../helpers/selectors";

type TrackRow = { id: number; rel_path: string; title: string | null };
type PatchResult = { outcome: string; version_id: number | null; fields: number };
type Versions = { items: { id: number; tags: Record<string, unknown> }[] };
type PlanRow = { track_id: number; old_rel: string; new_rel: string; status: string };
type Plan = { rows: PlanRow[]; ok: number };

async function writeApi<T>(api: TestApi, path: string, method: "POST" | "PUT" | "DELETE", data?: unknown): Promise<T> {  return api.request<T>(path, method, data);
}

async function createScannedLibrary(api: TestApi) {
  const name = `e2e-orghist-${Date.now()}-${Math.floor(Math.random() * 1000)}`;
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

async function patchTitle(api: TestApi, track: TrackRow, to: string) {
  const r = await writeApi<PatchResult>(api, "/api/patches", "POST", {
    track_id: track.id,
    changes: [{ field: "title", from: track.title, to }],
    source: { kind: "User" },
    confidence: null,
    request_id: `e2e-orghist-${track.id}-${Date.now()}-${Math.floor(Math.random() * 1000)}`,
  });
  expect(r.outcome).toBe("written");
}

/**
 * 整理预演只统计「有当前标签版本」的曲目（扫描的推断值不建版本，T90）。
 * 缺 artist/album 会落 skip-missing-field，所以在整理前先补出完整三字段。
 */
async function patchFullTags(api: TestApi, track: TrackRow, title: string): Promise<TrackRow> {
  const r = await writeApi<PatchResult>(api, "/api/patches", "POST", {
    track_id: track.id,
    changes: [
      { field: "title", from: track.title, to: title },
      { field: "artist", from: null, to: "E2E Artist" },
      { field: "album", from: null, to: "E2E Album" },
    ],
    source: { kind: "User" },
    confidence: null,
    request_id: `e2e-orgtags-${track.id}-${Date.now()}-${Math.floor(Math.random() * 1000)}`,
  });
  expect(r.outcome).toBe("written");
  const detail = await api.get<{ track: TrackRow }>(`/api/tracks/${track.id}`);
  return detail.track;
}

test.describe("Iter 3 历史回退与整理 [OL-15][OL-19]", () => {
  test("[OL-15:cancel-confirm] 版本链递增；取消回退不改库，确认回退生成新版本", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      const firstTitle = "E2E History V2";
      const secondTitle = "E2E History V3";
      await patchTitle(api, track, firstTitle);
      await patchTitle(api, track, secondTitle);

      const versions = await api.get<Versions>(`/api/tracks/${track.id}/versions`);
      // 扫描只落推断值、不建版本（T90）；两次手动补丁 = 2 个版本
      expect(versions.items.length).toBeGreaterThanOrEqual(2);
      const current = versions.items[0];
      const target = versions.items[1];
      expect(current.tags.title).toBe(secondTitle);
      expect(target.tags.title).toBe(firstTitle);

      await page.goto(`/history?track=${track.id}`);
      await tid(page, "app-shell").waitFor({ state: "visible" });
      await expect(tid(page, `history-version-${target.id}`)).toBeVisible();

      // 取消二次确认：不回退、不生成版本
      await tid(page, `history-revert-${target.id}`).click();
      await expect(tid(page, "history-confirm-panel")).toBeVisible();
      await tid(page, "history-cancel").click();
      await expect(tid(page, "history-confirm-panel")).toHaveCount(0);
      expect((await api.get<Versions>(`/api/tracks/${track.id}/versions`)).items.length).toBe(versions.items.length);
      expect((await api.get<{ tags: { title: string | null } }>(`/api/tracks/${track.id}`)).tags.title).toBe(secondTitle);

      // 确认二次确认：回退到目标版本，并把当前状态追加为新版本（版本链 +1）
      await tid(page, `history-revert-${target.id}`).click();
      await tid(page, "history-confirm").click();
      await expect
        .poll(async () => (await api.get<Versions>(`/api/tracks/${track.id}/versions`)).items.length)
        .toBe(versions.items.length + 1);
      expect((await api.get<{ tags: { title: string | null } }>(`/api/tracks/${track.id}`)).tags.title).toBe(firstTitle);
    } finally {
      await dropLibrary(api, lib.id);
    }
  });

  test("[OL-19:conflict-skip] 预览显示目标已存在的冲突行，默认策略为跳过", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      // 整理预演只含「有当前标签版本」的曲目，且缺字段会落 skip-missing-field；
      // 先补全三字段，再让目标名与夹具里已存在的文件同名。
      const full = await patchFullTags(api, track, track.title ?? "alpha01");
      const ext = track.rel_path.split(".").pop() ?? "flac";
      const template = `{title}.${ext}`;
      const plan = await writeApi<Plan>(api, "/api/organize/plan", "POST", { template });
      const row = plan.rows.find((r) => r.track_id === track.id);
      expect(row?.status, `目标 ${full.title}.${ext} 已存在应判冲突`).toBe("skip-exists");

      await page.addInitScript((id) => localStorage.setItem("mt.library", String(id)), lib.id);
      await page.goto("/organize");
      await tid(page, "app-shell").waitFor({ state: "visible" });
      await tid(page, "org-template").fill(template);
      await expect(tid(page, `org-preview-row-${track.id}`)).toBeVisible();
      await expect(tid(page, `org-preview-status-${track.id}`)).toBeVisible();
      await expect(tid(page, "org-strategy")).toHaveValue("skip");
      await expect(tid(page, "org-conflict-count")).toBeVisible();
    } finally {
      await dropLibrary(api, lib.id);
    }
  });

  test("[OL-19:conflict-skip] 应用后目标路径改变，反向恢复原位", async ({ page, api }) => {
    // 所有测试库共享同一个 MUSIC_DIR；若用 alpha01.flac 这类公共文件，
    // 别的库的同名 track 会先被移动、抢走源文件。这里复制一份**唯一文件名**，
    // 保证只有本用例的 track 引用它（MUSIC_DIR 是 disposable 副本）。
    const unique = `e2e-org-unique-${Date.now()}.flac`;
    const uniquePath = path.join(MUSIC_DIR, unique);
    fs.copyFileSync(path.join(MUSIC_DIR, "alpha01.flac"), uniquePath);

    const lib = await writeApi<{ id: number }>(api, "/api/libraries", "POST", {
      name: `e2e-org-${Date.now()}`,
      base_dir: MUSIC_DIR,
    });
    let track: TrackRow | undefined;
    const originalRel = unique;
    let reversed = false;
    try {
      const scan = await writeApi<{ job_id?: number }>(api, "/api/scan", "POST", { library_id: lib.id });
      await expect
        .poll(async () => (await api.job(scan.job_id!)).status, { timeout: 60_000, intervals: [300, 600, 1000] })
        .toBe("done");
      const list = await api.get<{ items: TrackRow[] }>(`/api/tracks?library_id=${lib.id}&limit=50`);
      track = list.items.find((t) => t.rel_path === unique);
      expect(track, `扫描应收录唯一文件 ${unique}`).toBeTruthy();
      await patchFullTags(api, track!, "E2E Unique");

      const template = `e2e-org-${lib.id}/{title}`;
      await page.addInitScript((id) => localStorage.setItem("mt.library", String(id)), lib.id);
      await page.goto("/organize");
      await tid(page, "org-template").fill(template);
      await expect(tid(page, "org-apply")).toBeEnabled({ timeout: 20_000 });
      await tid(page, "org-apply").click();
      await expect(tid(page, "org-msg")).toBeVisible();
      await expect
        .poll(async () => (await api.get<{ track: TrackRow }>(`/api/tracks/${track!.id}`)).track.rel_path)
        .not.toBe(originalRel);

      await tid(page, "org-reverse").click();
      await expect
        .poll(async () => (await api.get<{ track: TrackRow }>(`/api/tracks/${track!.id}`)).track.rel_path)
        .toBe(originalRel);
      reversed = true;
    } finally {
      if (!reversed) {
        await writeApi<unknown>(api, "/api/organize/reverse", "POST").catch(() => undefined);
      }
      await dropLibrary(api, lib.id);
      // 反向清单可能把文件挪回别处；确保唯一副本不残留
      if (fs.existsSync(uniquePath)) fs.rmSync(uniquePath, { force: true });
      else if (track) {
        const now = await api.get<{ track: TrackRow }>(`/api/tracks/${track.id}`).catch(() => null);
        if (now?.track.rel_path) fs.rmSync(path.join(MUSIC_DIR, now.track.rel_path), { force: true });
      }
    }
  });
});
