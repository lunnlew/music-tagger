/**
 * Iter 3 锁线（OL-11 字段/曲目锁，OL-25 锁管理抽屉与继承链）。
 *
 * 所有锁写入只针对本 spec 用 MUSIC_DIR 建的一次性库；浏览器同源 fetch
 * 携带 Origin，满足服务端 cookie 写请求的 CSRF 校验。
 * 已知缺口：当前应用没有把 LocksDrawer 挂到任何页面上（仅组件文件存在），
 * 所以抽屉筛选/释放只能走 API 断言；testid 已加，待接入后即可补 UI 步骤。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";

import type { TestApi } from "../helpers/api";
import { tid } from "../helpers/selectors";

type TrackRow = { id: number; rel_path: string; title: string | null };
type PatchResult = {
  track_id: number;
  outcome: string;
  version_id: number | null;
  fields: number;
  skipped: { field: string; reason: string }[];
};
type Versions = { items: { id: number }[] };
type LockRow = { id: number; kind: string; scope: string; effect: string; target_key: string | null };

async function writeApi<T>(api: TestApi, path: string, method: "POST" | "PUT" | "DELETE", data?: unknown): Promise<T> {  return api.request<T>(path, method, data);
}

async function createScannedLibrary(api: TestApi) {
  const name = `e2e-locks-${Date.now()}-${Math.floor(Math.random() * 1000)}`;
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

test.describe("Iter 3 锁 [OL-11][OL-25]", () => {
  test("[OL-11:locked-readonly] 字段锁拦自动写但手动编辑保持可写并生成版本", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      await writeApi<{ ok: boolean }>(api, "/api/locks", "POST", {
        kind: "business", scope: "field", effect: "readonly",
        target_key: `${track.id}:title`, owner: "e2e", ttl_ms: null,
      });
      const before = await api.get<Versions>(`/api/tracks/${track.id}/versions`);

      const auto = await writeApi<PatchResult>(api, "/api/patches", "POST", {
        track_id: track.id,
        changes: [{ field: "title", from: track.title, to: "E2E Field Lock Blocked" }],
        source: { kind: "Policy", level: 1 },
        confidence: 0.99,
        request_id: `e2e-field-lock-${track.id}-${Date.now()}`,
      });
      expect(auto.outcome).toBe("skipped");
      expect(auto.skipped[0]?.reason).toBe("locked:field");
      expect((await api.get<Versions>(`/api/tracks/${track.id}/versions`)).items.length).toBe(before.items.length);

      // Q14：业务锁只挡自动流程；手动输入框不置 readOnly，保存仍可写
      await page.goto(`/track/${track.id}`);
      await tid(page, "track-edit-toggle").click();
      await expect(tid(page, "track-field-title")).not.toHaveAttribute("readonly");
      await tid(page, "track-field-title").fill("E2E Manual After Field Lock");
      await tid(page, "track-save").click();
      await expect(tid(page, "track-msg")).toBeVisible();
      await expect
        .poll(async () => (await api.get<{ tags: { title: string | null } }>(`/api/tracks/${track.id}`)).tags.title)
        .toBe("E2E Manual After Field Lock");
      expect((await api.get<Versions>(`/api/tracks/${track.id}/versions`)).items.length).toBe(before.items.length + 1);
    } finally {
      await dropLibrary(api, lib.id);
    }
  });

  test("[OL-25:library-covers-child] 库级锁覆盖子曲目并在释放后解除", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      await writeApi<{ ok: boolean }>(api, "/api/locks", "POST", {
        kind: "business", scope: "library", effect: "readonly",
        target_key: String(lib.id), owner: "e2e", ttl_ms: null,
      });
      const before = await api.get<Versions>(`/api/tracks/${track.id}/versions`);

      // 子曲目没有自己的锁，但库级锁沿继承链生效：自动写应整首跳过
      const auto = await writeApi<PatchResult>(api, "/api/patches", "POST", {
        track_id: track.id,
        changes: [{ field: "title", from: track.title, to: "E2E Library Lock Blocked" }],
        source: { kind: "Policy", level: 1 },
        confidence: 0.99,
        request_id: `e2e-lib-lock-${track.id}-${Date.now()}`,
      });
      expect(auto.outcome).toBe("skipped");
      expect(auto.skipped[0]?.reason).toBe("locked:library");
      expect((await api.get<Versions>(`/api/tracks/${track.id}/versions`)).items.length).toBe(before.items.length);

      const locks = await api.get<{ items: LockRow[] }>(`/api/locks?library_id=${lib.id}`);
      const row = locks.items.find((l) => l.scope === "library" && l.target_key === String(lib.id));
      expect(row, "库级锁应出现在锁列表").toBeTruthy();

      // 页面可达性：抽屉组件目前未挂到 UI，先断言外壳与库已选中
      await page.addInitScript((id) => localStorage.setItem("mt.library", String(id)), lib.id);
      await page.goto("/library");
      await tid(page, "app-shell").waitFor({ state: "visible" });
      await expect(tid(page, "library-total")).toBeVisible();

      await writeApi<unknown>(api, `/api/locks/${row!.id}/release`, "POST", { owner: "e2e" });
      await expect
        .poll(async () => {
          const list = await api.get<{ items: LockRow[] }>(`/api/locks?library_id=${lib.id}`);
          return list.items.some((l) => l.id === row!.id);
        })
        .toBe(false);
    } finally {
      await dropLibrary(api, lib.id);
    }
  });
});
