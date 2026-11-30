/**
 * Iter 3 回收区（OL-26）。
 *
 * 删除会真的把夹具文件移进 <MUSIC_DIR>/.mt-trash，所以只在一次性库上做，
 * 并在 finally 中把仍未恢复的条目恢复原位；全程只用 MUSIC_DIR，不碰 NAS。
 * 写请求走浏览器同源 fetch（Origin + cookie），只读断言走 api fixture。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";

import type { TestApi } from "../helpers/api";
import { tid } from "../helpers/selectors";

type TrackRow = { id: number; rel_path: string; title: string | null; status?: string };
type TrashRow = { id: number; track_id: number | null; orig_path: string; deleted_at?: number };

async function writeApi<T>(api: TestApi, path: string, method: "POST" | "PUT" | "DELETE", data?: unknown): Promise<T> {  return api.request<T>(path, method, data);
}

async function createScannedLibrary(api: TestApi) {
  const name = `e2e-trash-${Date.now()}-${Math.floor(Math.random() * 1000)}`;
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

async function findTrashItem(api: TestApi, trackId: number): Promise<TrashRow | undefined> {
  const list = await api.get<{ items: TrashRow[] }>("/api/trash");
  return list.items.find((it) => it.track_id === trackId);
}

test.describe("Iter 3 回收区 [OL-26]", () => {
  test("[OL-26:cancel-confirm] 清空二次确认取消后条目仍在，随后可恢复原路径", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      await writeApi<unknown>(api, `/api/tracks/${track.id}/delete`, "POST");
      await expect.poll(async () => (await findTrashItem(api, track.id))?.id).toBeTruthy();
      const item = await findTrashItem(api, track.id);
      expect(item?.orig_path).toBeTruthy();

      await page.goto("/trash");
      await tid(page, "app-shell").waitFor({ state: "visible" });
      await expect(tid(page, `trash-row-${item!.id}`)).toBeVisible();

      // 二次确认：取消 ⇒ 绝不能真删文件/清库
      await tid(page, "trash-purge").click();
      const dialog = page.getByRole("dialog");
      await expect(dialog).toBeVisible();
      await dialog.getByRole("button").first().click();
      await expect(dialog).toHaveCount(0);
      expect(await findTrashItem(api, track.id), "取消确认不应清理条目").toBeTruthy();

      // 走 UI 恢复：回收区条目消失且曲目回到 active
      await tid(page, `trash-restore-${item!.id}`).click();
      await expect.poll(async () => await findTrashItem(api, track.id)).toBeUndefined();
      const detail = await api.get<{ track: TrackRow }>(`/api/tracks/${track.id}`);
      expect(detail.track.status).toBe("active");
    } finally {
      // 失败时也要把夹具文件放回原位
      const leftover = await findTrashItem(api, track.id).catch(() => undefined);
      if (leftover) {
        await writeApi<unknown>(api, `/api/trash/${leftover.id}/restore`, "POST").catch(() => undefined);
      }
      await dropLibrary(api, lib.id);
    }
  });

  test("[OL-26:cancel-confirm] 空回收区显示空态", async ({ page }) => {
    await page.route("**/api/trash", (route) =>
      route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ items: [] }) }),
    );
    await page.goto("/trash");
    await expect(tid(page, "trash-empty")).toBeVisible();
    await expect(tid(page, "trash-purge")).toBeVisible();
  });
});
