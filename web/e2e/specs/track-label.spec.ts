/**
 * 单曲页「厂牌」展示（#877 / 父单 #1）。
 *
 * 数据本来就在库里：扫描时文件里的 LABEL / PUBLISHER 帧会映射成 `tag.label`
 * （`mt-tagger/src/read.rs:370`、`mt-db/src/repo.rs:59`），`GET /api/tracks/{id}`
 * 也把它放在 `tags.label` 里。旧页面把这行写死成空串（注释说「数据库暂未存」已过时），
 * 于是用户明明有厂牌却永远看到「未设置」。本 spec 钉住「写进库的值 → 页面看得见」，
 * 并确认清空后回到空态。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import type { TestApi } from "../helpers/api";
import { tid } from "../helpers/selectors";

type TrackRow = { id: number; title: string | null };
type PatchResult = { track_id: number; outcome: string; version_id: number | null };
type Detail = { tags: { label?: string | null } };

async function writeApi<T>(api: TestApi, path: string, method: "POST" | "DELETE", data?: unknown): Promise<T> {
  return api.request<T>(path, method, data);
}

async function createScannedLibrary(api: TestApi) {
  const name = `e2e-label-${Date.now()}-${Math.floor(Math.random() * 1000)}`;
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

test.describe("单曲页厂牌展示 [OL-10:label]", () => {
  test("[OL-10:label-display] 库里已有的厂牌在单曲页左栏显示，清空后回到未设置", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    const value = "E2E 厂牌 Records";
    try {
      const patched = await writeApi<PatchResult>(api, "/api/patches", "POST", {
        track_id: track.id,
        changes: [{ field: "extra:label", from: null, to: value }],
        source: { kind: "User" },
        confidence: null,
        request_id: `e2e-label-${track.id}-${Date.now()}`,
        origin: null,
      });
      expect(patched.outcome, "厂牌写入应被接受").toBe("written");
      await expect
        .poll(async () => (await api.get<Detail>(`/api/tracks/${track.id}`)).tags.label)
        .toBe(value);

      await page.goto(`/track/${track.id}`);
      const row = tid(page, "track-view-label");
      await expect(row.locator(".fv")).toHaveText(value);
      // 只读展示：这一行不带输入框，页面也不发写请求（#877 验收 3）
      await expect(row.locator("input")).toHaveCount(0);

      // 清空后回到空态：不把「没有值」显示成上一次的值，
      // 也不因为别的扩展字段有值就串到厂牌上（验证判决残余 1）
      await writeApi<PatchResult>(api, "/api/patches", "POST", {
        track_id: track.id,
        changes: [{ field: "comment", from: null, to: "备注里的内容" }],
        source: { kind: "User" },
        confidence: null,
        request_id: `e2e-label-comment-${track.id}-${Date.now()}`,
        origin: null,
      });
      await expect
        .poll(async () => (await api.get<{ tags: { comment?: string | null } }>(`/api/tracks/${track.id}`)).tags.comment)
        .toBe("备注里的内容");
      await writeApi<PatchResult>(api, "/api/patches", "POST", {
        track_id: track.id,
        changes: [{ field: "extra:label", from: value, to: null }],
        source: { kind: "User" },
        confidence: null,
        request_id: `e2e-label-clear-${track.id}-${Date.now()}`,
        origin: null,
      });
      await expect
        .poll(async () => (await api.get<Detail>(`/api/tracks/${track.id}`)).tags.label ?? "")
        .toBe("");
      let pagePatches = 0;
      page.on("request", (req) => {
        if (req.method() === "POST" && req.url().includes("/api/patches")) pagePatches += 1;
      });
      await page.reload();
      await expect(tid(page, "track-view-label").locator(".fv")).toHaveText("未设置");
      expect(pagePatches, "只看详情页不应发写请求").toBe(0);
    } finally {
      await dropLibrary(api, lib.id);
    }
  });
});
