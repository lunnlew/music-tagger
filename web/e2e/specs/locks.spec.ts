/**
 * Iter 3 锁线（OL-11 字段/曲目锁，OL-25 锁管理抽屉与继承链）。
 *
 * 所有锁写入只针对本 spec 用 MUSIC_DIR 建的一次性库；浏览器同源 fetch
 * 携带 Origin，满足服务端 cookie 写请求的 CSRF 校验。
 *
 * #492 之后曲库页真的挂上了 `LocksDrawer`（之前只有组件文件、没有任何页面
 * import 它，所以抽屉里的筛选与「释放」按钮从来没有被点过）。第三个用例
 * 因此走完整的界面链路：加锁 → 抽屉里看得见这一行 → 点「释放」→ 行消失。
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

      // 页面可达性：抽屉挂在曲库页（#492）。这里先确认外壳与库已选中，
      // 真正的「列表可见 → 解锁」链路在下一个用例里走完整界面。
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

  /**
   * #492 验收 1：用户能不能在界面上看见锁并解锁。
   *
   * 之前的缺口是「组件写好了但没挂到任何页面」——这类缺口 API 断言永远是绿的，
   * 因为它压根不碰界面。所以这条必须走界面：抽屉里的行 → 点释放 → 行消失，
   * 并且后端列表也真的少了一条（不能只是界面上没了）。
   */
  test("[OL-25:drawer-lists-and-releases] 锁列表在界面上可见，点「释放」后行消失", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      await writeApi<{ ok: boolean }>(api, "/api/locks", "POST", {
        kind: "business", scope: "track", effect: "readonly",
        target_key: String(track.id), owner: "ui", ttl_ms: null,
      });
      const locks = await api.get<{ items: LockRow[] }>(`/api/locks?library_id=${lib.id}`);
      const row = locks.items.find((l) => l.scope === "track" && l.target_key === String(track.id));
      expect(row, "刚加的曲目锁应出现在锁列表").toBeTruthy();

      // 选中这条库并打开曲库页；一行锁都不显示的抽屉是这次要修的病
      await page.addInitScript((id) => localStorage.setItem("mt.library", String(id)), lib.id);
      await page.goto("/library");
      await tid(page, "app-shell").waitFor({ state: "visible" });

      await tid(page, "locks-toggle").click();
      const panel = tid(page, "locks-panel");
      await expect(panel).toBeVisible();
      // 继承规则必须写出来：用户只有知道「父级锁子级解不开」才不会以为按钮坏了
      await expect(tid(page, "locks-inheritance")).toBeVisible();

      const lockRow = tid(page, `lock-row-${row!.id}`);
      await expect(lockRow).toBeVisible();
      await expect(lockRow).toContainText("曲目");
      // 加锁时间来自接口的 acquired_at（之前接口不返回这一列，界面无从显示）
      await expect(tid(page, `lock-acquired-${row!.id}`)).not.toHaveText("—");

      // 按范围筛选：切到「库」这一档后，曲目锁不该还在
      await tid(page, "locks-filter-library").click();
      await expect(tid(page, `lock-row-${row!.id}`)).toHaveCount(0);
      await tid(page, "locks-filter-all").click();
      await expect(tid(page, `lock-row-${row!.id}`)).toBeVisible();

      // 释放：界面行消失，后端也不再返回它
      await tid(page, `lock-release-${row!.id}`).click();
      await expect(tid(page, `lock-row-${row!.id}`)).toHaveCount(0);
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

  /**
   * #492 验收 2：曲库「已锁定」桶点开时要直接看见锁列表。
   *
   * 这条单独成用例是因为它守的是 `LibraryPage` 传给抽屉的 `openSignal`
   * —— 抽屉能手动打开（上一条用例）不等于「点了已锁定就会展开」：
   * 把 `openSignal={filter === "locked"}` 写成 `false`，上一条照样绿。
   */
  test("[OL-25:locked-bucket-opens-drawer] 已锁定筛选/深链直接展开锁列表", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      await writeApi<{ ok: boolean }>(api, "/api/locks", "POST", {
        kind: "business", scope: "track", effect: "readonly",
        target_key: String(track.id), owner: "ui", ttl_ms: null,
      });
      const locks = await api.get<{ items: LockRow[] }>(`/api/locks?library_id=${lib.id}`);
      const row = locks.items.find((l) => l.scope === "track" && l.target_key === String(track.id));
      expect(row, "刚加的曲目锁应出现在锁列表").toBeTruthy();

      await page.addInitScript((id) => localStorage.setItem("mt.library", String(id)), lib.id);
      // 深链（/locks 重定向到的正是这个地址）：不点任何按钮，抽屉应已展开
      await page.goto("/library?smart=locked");
      await tid(page, "app-shell").waitFor({ state: "visible" });
      await expect(tid(page, "locks-panel")).toBeVisible();
      await expect(tid(page, `lock-row-${row!.id}`)).toBeVisible();
    } finally {
      await dropLibrary(api, lib.id);
    }
  });
});
