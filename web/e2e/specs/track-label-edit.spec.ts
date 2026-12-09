/**
 * 单曲页「厂牌」可编辑（#885 / 父单 #1）。
 *
 * 左栏「厂牌」只读展示已在 #877 接通；本 spec 钉住**编辑面板**这一行：
 * 用户在「手动编辑字段」里改厂牌 → 「保存更改」→
 *   1) 补丁字段名是 `extra:label`（后端 patches.rs:1448 去前缀 → tag.label）；
 *   2) 左栏 `track-view-label` 立即显示新值；
 *   3) `GET /api/tracks/{id}` 的 tags.label 真的变了（不是只改了界面状态）；
 *   4) 清空后回到「未设置」。
 * 反例：把编辑框接回只读值或把补丁字段名写成 `label`，本用例都应变红。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import type { TestApi } from "../helpers/api";
import { tid } from "../helpers/selectors";

type TrackRow = { id: number; title: string | null };
type Detail = { tags: { label?: string | null; title?: string | null } };

async function writeApi<T>(api: TestApi, path: string, method: "POST" | "DELETE", data?: unknown): Promise<T> {
  return api.request<T>(path, method, data);
}

async function createScannedLibrary(api: TestApi) {
  const name = `e2e-label-edit-${Date.now()}-${Math.floor(Math.random() * 1000)}`;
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

test.describe("单曲页厂牌可编辑 [OL-10:label-edit]", () => {
  test("[OL-10:label-edit-save] 编辑面板能改厂牌，保存后左栏与接口都更新", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    const value = `E2E 新厂牌 ${Date.now()}`;
    try {
      const before = await api.get<Detail>(`/api/tracks/${track.id}`);
      const titleBefore = before.tags.title ?? null;

      await page.goto(`/track/${track.id}`);
      // 打开「手动编辑字段」面板
      await tid(page, "track-edit-toggle").click();

      const input = tid(page, "track-field-extra:label");
      await expect(input).toBeVisible();
      await input.fill(value);

      // 保存时抓补丁字段名：必须是 extra:label，不能是 label
      const patchFields: string[] = [];
      page.on("request", (req) => {
        if (req.method() === "POST" && req.url().includes("/api/patches")) {
          const body = req.postDataJSON() as { changes?: { field: string }[] } | null;
          for (const ch of body?.changes ?? []) patchFields.push(ch.field);
        }
      });

      await tid(page, "track-save").click();

      // 左栏立即反映新值
      await expect(tid(page, "track-view-label").locator(".fv")).toHaveText(value);
      // 库里真的写了
      await expect
        .poll(async () => (await api.get<Detail>(`/api/tracks/${track.id}`)).tags.label ?? "")
        .toBe(value);
      expect(patchFields, "厂牌的补丁字段名必须是 extra:label").toEqual(["extra:label"]);
      // 其余字段不受影响
      const after = await api.get<Detail>(`/api/tracks/${track.id}`);
      expect(after.tags.title ?? null).toBe(titleBefore);

      // 清空 → 回到「未设置」
      await input.fill("");
      await tid(page, "track-save").click();
      await expect
        .poll(async () => (await api.get<Detail>(`/api/tracks/${track.id}`)).tags.label ?? "")
        .toBe("");
      await page.reload();
      await expect(tid(page, "track-view-label").locator(".fv")).toHaveText("未设置");

      // 验收 4：其余字段的补丁字段名不变 —— 改标题时必须仍发 `title`（不是 `extra:title`），
      // 否则别的字段编辑会静默失效（验证判决残余，本 PR 内闭合）
      const newTitle = `${titleBefore ?? "E2E"} 改`;
      patchFields.length = 0;
      await tid(page, "track-edit-toggle").click();
      await tid(page, "track-field-title").fill(newTitle);
      await tid(page, "track-save").click();
      await expect
        .poll(async () => (await api.get<Detail>(`/api/tracks/${track.id}`)).tags.title ?? "")
        .toBe(newTitle);
      expect(patchFields, "标题的补丁字段名必须仍是 title").toEqual(["title"]);
      await expect(tid(page, "track-view-title").locator(".fv")).toHaveText(newTitle);
    } finally {
      await writeApi<unknown>(api, `/api/libraries/${lib.id}`, "DELETE").catch(() => undefined);
    }
  });
});