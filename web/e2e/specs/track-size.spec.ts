/**
 * 单曲页「大小」显示文件体积（#884 / 父单 #1）。
 *
 * 数据早在库里：扫描 / 补标签把文件字节数写进 `track.file_size`（`scanim.rs` 的
 * 「按大小补一次」路径），`/api/duplicates` 也一直在读它；但 `TrackDto` 没透出这个字段，
 * 页面只能把这一行写死成空串 —— 用户永远看到「未设置」。
 *
 * 这里钉的是**界面这一层**：详情响应里的 `file_size` → 页面显示的格式化体积，
 * 以及 `0`（没测到）保持「未设置」而不是「0 B」。接口真的把库里的字节数透出来
 * 由 `crates/mt-server/src/tests.rs::track_dto_carries_file_size_from_track_row` 钉住
 * （本机只要扫描还在补 `track.file_size`，这里的断言就不能依赖扫描时序）。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import type { TestApi } from "../helpers/api";
import { tid } from "../helpers/selectors";
import { formatBytes } from "../../src/features/library/duplicates";

type TrackRow = { id: number; title: string | null };
type Detail = { track: Record<string, unknown>; tags?: unknown; versions?: number; pos?: unknown };

const KNOWN_SIZE = 9_400_000;

async function writeApi<T>(api: TestApi, path: string, method: "POST" | "DELETE", data?: unknown): Promise<T> {
  return api.request<T>(path, method, data);
}

async function createScannedLibrary(api: TestApi) {
  const name = `e2e-size-${Date.now()}-${Math.floor(Math.random() * 1000)}`;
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

test.describe("单曲页大小展示 [OL-10:size]", () => {
  test("[OL-10:size-display] 大小按 file_size 显示格式化体积，0 保持未设置", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      // 详情响应里的 file_size 换成已知字节数：断言页面显示的正是这个体积的格式化结果。
      // 真实库的 file_size 由扫描 / 补标签异步补，E2E 不依赖那一刻的值（接口层见 Rust 用例）。
      let size = KNOWN_SIZE;
      await page.route(`**/api/tracks/${track.id}`, async (route) => {
        const response = await route.fetch();
        const json = (await response.json()) as Detail;
        json.track.file_size = size;
        await route.fulfill({ response, json });
      });

      await page.goto(`/track/${track.id}`);
      const row = tid(page, "track-view-size");
      await expect(row.locator(".fv")).toHaveText(formatBytes(KNOWN_SIZE));
      // #892：右栏「文件」页签里同名的一行原先写死「—」，同一页两处不一致；
      // 它读的是同一个 `track.file_size`，必须在同一份响应下给出同一个体积。
      await tid(page, "track-tab-file").click();
      await expect(tid(page, "track-file-size")).toHaveText(formatBytes(KNOWN_SIZE));
      // 只读展示：这一行没有输入框，也不该因为展示体积触发写请求
      await expect(row.locator("input")).toHaveCount(0);

      // 反例守卫：期望值若只取自被测的 `formatBytes` + 单一尺寸，把右栏值写死成
      // `formatBytes(9_400_000)` 也会全绿。换一个量级、期望值写成字面量再断一次。
      size = 512;
      await page.reload();
      await tid(page, "track-tab-file").click();
      await expect(tid(page, "track-file-size")).toHaveText("512 B");

      // 0 = 库里没测到大小：空态是「未设置」，不能显示成「0 B」或上一次的值
      size = 0;
      await page.reload();
      await expect(tid(page, "track-view-size").locator(".fv")).toHaveText("未设置");
      // 右栏没有「未设置」这一行，空态沿用本栏的「—」
      await tid(page, "track-tab-file").click();
      await expect(tid(page, "track-file-size")).toHaveText("—");
    } finally {
      await dropLibrary(api, lib.id);
    }
  });
});
