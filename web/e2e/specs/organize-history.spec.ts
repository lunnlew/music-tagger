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

/**
 * #498 验收 5：整理归档的默认模板在**没有碟号**时不该留下字面量 `-`。
 *
 * 现场：单碟专辑（很常见）的曲目没有 `disc_no`，旧默认模板
 * `.../{disc:02}-{track:02} {title}` 渲染成 `-01 晴天.flac`——以破折号开头的畸形
 * 文件名，用户点「移动」后磁盘上就真长这样。修法是把年份与碟号连同分隔符收进条件段。
 *
 * 这里不填模板（用页面默认值），走一次真实扫描 + 补标签，然后断言预览里的目标路径。
 * 单独复制一份夹具文件，避免与共享 MUSIC_DIR 里的同名曲目抢同一个目标路径。
 */
async function patchOrganizeFields(
  api: TestApi,
  track: TrackRow,
  fields: Array<{ field: string; to: string }>,
): Promise<void> {
  const r = await writeApi<PatchResult>(api, "/api/patches", "POST", {
    track_id: track.id,
    changes: fields.map((f) => ({ field: f.field, from: null, to: f.to })),
    source: { kind: "User" },
    confidence: null,
    request_id: `e2e-orgdisc-${track.id}-${Date.now()}-${Math.floor(Math.random() * 1000)}`,
  });
  expect(r.outcome).toBe("written");
}

test.describe("#498 整理默认模板", () => {
  test("[OL-19:default-template-no-disc-dash] 默认模板不给无碟号曲目生成 `-01` 前缀", async ({ page, api }) => {
    const unique = `e2e-nodisc-${Date.now()}.flac`;
    const uniquePath = path.join(MUSIC_DIR, unique);
    fs.copyFileSync(path.join(MUSIC_DIR, "alpha01.flac"), uniquePath);

    const lib = await writeApi<{ id: number }>(api, "/api/libraries", "POST", {
      name: `e2e-nodisc-${Date.now()}`,
      base_dir: MUSIC_DIR,
    });
    try {
      const scan = await writeApi<{ job_id?: number }>(api, "/api/scan", "POST", { library_id: lib.id });
      await expect
        .poll(async () => (await api.job(scan.job_id!)).status, { timeout: 60_000, intervals: [300, 600, 1000] })
        .toBe("done");
      const list = await api.get<{ items: TrackRow[] }>(`/api/tracks?library_id=${lib.id}&limit=50`);
      const track = list.items.find((t) => t.rel_path === unique);
      expect(track, `扫描应收录唯一文件 ${unique}`).toBeTruthy();

      // 整理预演要求 title/artist/album 齐全；碟号**故意不设**，曲序显式设为 1。
      await patchOrganizeFields(api, track!, [
        { field: "title", to: "E2E No Disc" },
        { field: "artist", to: "E2E Artist" },
        { field: "album", to: "E2E Album" },
        { field: "year", to: "2003" },
        { field: "track_no", to: "1" },
      ]);
      const detail = await api.get<{ tags: { disc_no: number | null; track_no: number | null } }>(
        `/api/tracks/${track!.id}`,
      );
      expect(detail.tags.disc_no, "夹具曲目不应带碟号（否则测不到该分支）").toBeNull();
      expect(detail.tags.track_no).toBe(1);

      await page.addInitScript((id) => localStorage.setItem("mt.library", String(id)), lib.id);
      await page.goto("/organize");
      await tid(page, "app-shell").waitFor({ state: "visible" });

      // 不填模板 = 用页面默认值（与后端 DEFAULT_TEMPLATE 同源）
      const row = tid(page, `org-preview-row-${track!.id}`);
      await expect(row).toBeVisible();
      const target = (await row.locator("td.now").innerText()).trim();
      expect(target, `目标路径：${target}`).toContain("E2E Album/01 E2E No Disc.flac");
      expect(target, `目标路径不应有 \`-01\` 这类以破折号开头的文件名：${target}`).not.toContain("-01");
    } finally {
      await dropLibrary(api, lib.id);
      if (fs.existsSync(uniquePath)) fs.rmSync(uniquePath, { force: true });
    }
  });
});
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

/**
 * #498 验收 3 · 历史版本的「写入来源」要按真实动作标注。
 *
 * 曾经 `/history` 只有一个 `default: 手动编辑` 兜底，于是匹配写入、复核接受、
 * 编码修复、手工改字段在历史里长得一模一样。这条用例走**真实界面**：
 * 曲目页「手动编辑字段」→ 改标题 → 保存更改，然后断言
 *   ① 后端落库的 `decision.origin` 是 null（手工改字段，不是任何一种自动来源）；
 *   ② 历史页该版本徽标显示「手动编辑」。
 *
 * 反例：把 `TrackPage.save()` 的 `origin` 写成 `"match"`，①② 都红。
 */
test.describe("Iter 3 历史来源 [#498]", () => {
  test("[OL-15:version-origin-manual] 手动编辑字段保存后，历史标「手动编辑」而不是某个自动来源", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      await page.addInitScript((id) => localStorage.setItem("mt.library", String(id)), lib.id);
      await page.goto(`/track/${track.id}`);
      await tid(page, "app-shell").waitFor({ state: "visible" });

      // 展开「手动编辑字段」，改一个字段后保存（= 用户手工改字段）
      await tid(page, "track-edit-toggle").click();
      const titleInput = tid(page, "track-field-title");
      await expect(titleInput).toBeVisible();
      await titleInput.fill("E2E Origin Manual");
      await tid(page, "track-save").click();
      await expect(tid(page, "track-msg")).toBeVisible();

      // ① 后端口径：手工改字段不传来源
      const versions = await api.get<{
        items: { id: number; tags: Record<string, unknown>; decision?: { origin?: string | null } | null }[];
      }>(`/api/tracks/${track.id}/versions`);
      const manual = versions.items[0];
      expect(manual.tags.title, "版本应记下刚才手工填的标题").toBe("E2E Origin Manual");
      expect(
        manual.decision?.origin ?? null,
        "手工改字段不得被标成任何自动来源（match / review / encoding …）",
      ).toBeNull();

      // ② 界面口径：历史页徽标说「手动编辑」
      await page.goto(`/history?track=${track.id}`);
      await tid(page, "app-shell").waitFor({ state: "visible" });
      const row = tid(page, `history-version-${manual.id}`);
      await expect(row).toBeVisible();
      await expect(row, "手工改字段的版本应显示「手动编辑」").toContainText("手动编辑");
    } finally {
      await dropLibrary(api, lib.id);
    }
  });
});
