/**
 * 单曲页「作词」「语言」展示（#881 / 父单 #1）。
 *
 * 数据本来就在库里：扫描把 `ItemKey::Lyricist` 读进 `tag.lyricist` 一列，
 * 把 LANGUAGE / TLAN 帧归一成 `TagSet.language`（`mt-core/src/model.rs` 的 `set_extra`），
 * `GET /api/tracks/{id}` 返回的 `tags` 就是整个 `TagSet`。旧页面这两行都不显示，
 * 文件里有作词 / 语言标签的用户看不到任何东西。本 spec 钉住「写进库的值 → 页面看得见」，
 * 并确认清空后回到空态、不串到相邻字段。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import type { TestApi } from "../helpers/api";
import { tid } from "../helpers/selectors";

type TrackRow = { id: number; title: string | null };
type PatchResult = { track_id: number; outcome: string; version_id: number | null };
type Detail = { tags: { lyricist?: string | null; language?: string | null; composer?: string | null } };

async function writeApi<T>(api: TestApi, path: string, method: "POST" | "DELETE", data?: unknown): Promise<T> {
  return api.request<T>(path, method, data);
}

async function patchFields(api: TestApi, trackId: number, changes: { field: string; from: string | null; to: string | null }[]) {
  return writeApi<PatchResult>(api, "/api/patches", "POST", {
    track_id: trackId,
    changes,
    source: { kind: "User" },
    confidence: null,
    request_id: `e2e-ll-${trackId}-${Date.now()}-${Math.floor(Math.random() * 1000)}`,
    origin: null,
  });
}

async function createScannedLibrary(api: TestApi) {
  const name = `e2e-ll-${Date.now()}-${Math.floor(Math.random() * 1000)}`;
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

test.describe("单曲页作词 / 语言展示 [OL-10:lyricist-language]", () => {
  test("[OL-10:lyricist-language-display] 库里的作词与语言在单曲页显示，清空后回到未设置且不串字段", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    const lyricist = "E2E 作词者";
    const language = "jpn";
    const composer = "E2E 作曲者";
    try {
      const patched = await patchFields(api, track.id, [
        { field: "lyricist", from: null, to: lyricist },
        { field: "extra:language", from: null, to: language },
        { field: "composer", from: null, to: composer },
      ]);
      expect(patched.outcome, "作词 / 语言写入应被接受").toBe("written");

      // 先确认库里真有：接口没返回，页面再怎么画都无意义
      await expect
        .poll(async () => {
          const d = await api.get<Detail>(`/api/tracks/${track.id}`);
          return [d.tags.lyricist ?? "", d.tags.language ?? ""].join("|");
        })
        .toBe(`${lyricist}|${language}`);

      // 写请求计数从首次打开就挂着：整段详情页交互（含首屏）都不该发 patch
      let pagePatches = 0;
      page.on("request", (req) => {
        if (req.method() === "POST" && req.url().includes("/api/patches")) pagePatches += 1;
      });

      await page.goto(`/track/${track.id}`);
      const lyricistRow = tid(page, "track-view-lyricist");
      const languageRow = tid(page, "track-view-language");
      // 行标题也要钉住：只钉 testid→值的话，两行的标签互换（「作词: jpn」）测试仍绿
      await expect(lyricistRow.locator(".fk")).toHaveText("作词");
      await expect(languageRow.locator(".fk")).toHaveText("语言");
      await expect(lyricistRow.locator(".fv")).toHaveText(lyricist);
      await expect(languageRow.locator(".fv")).toHaveText(language);
      // 只读展示：两行都不带输入框，页面也不发写请求（#881 验收 4）
      await expect(lyricistRow.locator("input")).toHaveCount(0);
      await expect(languageRow.locator("input")).toHaveCount(0);

      // 清空这两项：各自回到「未设置」，且相邻的「作曲」不被带走（不串字段）
      const cleared = await patchFields(api, track.id, [
        { field: "lyricist", from: lyricist, to: null },
        { field: "extra:language", from: language, to: null },
      ]);
      expect(cleared.outcome, "清空应被接受").toBe("written");
      await expect
        .poll(async () => {
          const d = await api.get<Detail>(`/api/tracks/${track.id}`);
          return [d.tags.lyricist ?? "", d.tags.language ?? "", d.tags.composer ?? ""].join("|");
        })
        .toBe(`||${composer}`);

      await page.reload();
      await expect(tid(page, "track-view-lyricist").locator(".fv")).toHaveText("未设置");
      await expect(tid(page, "track-view-language").locator(".fv")).toHaveText("未设置");
      // 隔壁那行还在：清空作词/语言不该动到作曲
      await expect(tid(page, "track-view-composer").locator(".fv")).toHaveText(composer);
      expect(pagePatches, "只看详情页不应发写请求").toBe(0);
    } finally {
      await dropLibrary(api, lib.id);
    }
  });
});
