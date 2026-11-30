/**
 * Iter 2 · 表单与输入矩阵：单曲编辑（OL-10）与编码修复歧义不写（OL-17）。
 *
 * 只走 data-testid / getByRole；异步终态用 expect.poll；不依赖任何可见文案。
 * OL-17 的页面（/encoding）不在本迭代可编辑源码清单内，因此用
 * 「UI 入口可达 + API 扫描结果双断言 + 加载后歧义字段未被写入」覆盖。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import { tid } from "../helpers/selectors";
import { driveInputCase, matrixCases, type InputCase } from "../helpers/input-matrix";
import { uniqueName, type TestApi } from "../helpers/api";
import type { Page } from "playwright/test";

interface TrackDetail {
  track: { id: number; library_id: number };
  tags: Record<string, string | number | null>;
}

/** 找一个可编辑曲目：优先复用已有库，否则建一次性库并扫描。 */
async function arrangeTrack(api: TestApi): Promise<{ libraryId: number; trackId: number }> {
  const libs = await api.listLibraries();
  for (const lib of libs) {
    try {
      const counts = await api.counts(lib.id);
      if (counts.total <= 0) continue;
      const list = await api.get<{ items: Array<{ id: number }> }>(
        `/api/tracks?library_id=${lib.id}&offset=0&limit=1`,
      );
      if (list.items.length > 0) return { libraryId: lib.id, trackId: list.items[0].id };
    } catch {
      // 离线/不可读的库跳过，继续找下一个
    }
  }

  const lib = await api.createLibrary(uniqueName("ol10"), MUSIC_DIR);
  const scan = await api.post<{ job_id?: number }>("/api/scan", { library_id: lib.id });
  if (scan.job_id) {
    await expect
      .poll(async () => (await api.job(scan.job_id!)).status, {
        timeout: 90_000,
        intervals: [500, 1000],
        message: `建库后扫描 job ${scan.job_id} 未到终态`,
      })
      .toBe("done");
  }
  const list = await api.get<{ items: Array<{ id: number }> }>(
    `/api/tracks?library_id=${lib.id}&offset=0&limit=1`,
  );
  expect(list.items.length, "一次性库扫描后应至少有一首曲目").toBeGreaterThan(0);
  return { libraryId: lib.id, trackId: list.items[0].id };
}

async function openEditor(page: Page, trackId: number): Promise<void> {
  await page.goto(`/track/${trackId}`);
  await expect(page).toHaveURL(new RegExp(`/track/${trackId}$`));
  await tid(page, "app-shell").waitFor({ state: "visible" });
  await tid(page, "track-edit-toggle").click();
  await expect(tid(page, "track-save")).toBeVisible();
}

/** 保存后等 API 读到新真值（保存只写库，不写盘）。 */
async function waitTag<T>(api: TestApi, trackId: number, field: string, wanted: T): Promise<void> {
  await expect
    .poll(
      async () => {
        const detail = await api.get<TrackDetail>(`/api/tracks/${trackId}`);
        return detail.tags[field] as unknown;
      },
      { timeout: 20_000, message: `字段 ${field} 未在 API 回读到 ${String(wanted)}` },
    )
    .toBe(wanted);
}

test.describe("Iter 2 单曲编辑与编码 [OL-10][OL-17]", () => {
  test("[OL-10:empty] 空值与 IME 组合回车不会提前保存，放弃修改可回退", async ({ page, api }) => {
    const { trackId } = await arrangeTrack(api);
    const before = await api.get<TrackDetail>(`/api/tracks/${trackId}`);
    const original = String(before.tags.title ?? "");

    let patchCount = 0;
    await page.route("**/api/patches", async (route) => {
      patchCount += 1;
      await route.continue();
    });

    await openEditor(page, trackId);
    const title = tid(page, "track-field-title");

    // 输入矩阵 empty 分支：清空标题，UI 立即反映为空串，但 API 真值未动
    const emptyCase: InputCase = matrixCases({ valid: original || "matrix-title" })[0];
    await driveInputCase(title, "input", emptyCase);
    expect(await title.inputValue()).toBe("");
    const untouched = await api.get<TrackDetail>(`/api/tracks/${trackId}`);
    expect(untouched.tags.title ?? "").toBe(original);

    // IME 分支：compositionstart → Enter → compositionend，组合期间不得提交
    const imeCase = matrixCases({
      valid: original || "matrix-title",
      ime: { draft: "拼字中", committed: "日本語タイトル" },
    }).find((c) => c.branch === "ime")!;
    await driveInputCase(title, "input", imeCase, { submitCount: () => patchCount });
    expect(patchCount, "IME 组合中的 Enter 不应触发保存").toBe(0);

    // 放弃修改：回到 API 真值
    await tid(page, "track-reset").click();
    await expect(title).toHaveValue(original);
    const after = await api.get<TrackDetail>(`/api/tracks/${trackId}`);
    expect(after.tags.title ?? "").toBe(original);
  });

  test("[OL-10:invalid] 非法年份不落库为字符串，刷新后回读为空", async ({ page, api }) => {
    const { trackId } = await arrangeTrack(api);
    await openEditor(page, trackId);

    const invalidCase = matrixCases({ valid: "2005", invalid: "not-a-year" }).find(
      (c) => c.branch === "invalid",
    )!;
    await driveInputCase(tid(page, "track-field-year"), "input", invalidCase);
    await tid(page, "track-save").click();
    await expect(tid(page, "track-msg")).toBeVisible();

    // 后端把非法数字解析为 None 或原样保留的合法数字：绝不把字符串写进 year
    await expect
      .poll(async () => {
        const d = await api.get<TrackDetail>(`/api/tracks/${trackId}`);
        const y = d.tags.year as unknown;
        return y === null || typeof y === "number";
      }, { timeout: 20_000, message: "year 落库成了非数字" })
      .toBe(true);

    await page.reload();
    await tid(page, "app-shell").waitFor({ state: "visible" });
    await tid(page, "track-edit-toggle").click();
    const year = tid(page, "track-field-year");
    await expect(year).not.toHaveValue("not-a-year");
    await expect(year).toHaveValue(/^\d*$/);
  });

  test("[OL-10:clear] 合法值保存回读后再清空，库与 UI 同步为 null", async ({ page, api }) => {
    const { trackId } = await arrangeTrack(api);
    await openEditor(page, trackId);

    const title = tid(page, "track-field-title");
    const validCase = matrixCases({ valid: "E2E-Matrix-Valid-Title" }).find((c) => c.branch === "valid")!;
    await driveInputCase(title, "input", validCase);
    await tid(page, "track-save").click();
    await waitTag(api, trackId, "title", "E2E-Matrix-Valid-Title");

    await page.reload();
    await tid(page, "app-shell").waitFor({ state: "visible" });
    await tid(page, "track-edit-toggle").click();
    await expect(tid(page, "track-field-title")).toHaveValue("E2E-Matrix-Valid-Title");
    await expect(tid(page, "track-view-title")).toContainText("E2E-Matrix-Valid-Title");

    // 清空分支：保存后 title 为 null，刷新回读仍为空
    const clearCase = matrixCases({ valid: "x", clear: "" }).find((c) => c.branch === "clear")!;
    await driveInputCase(tid(page, "track-field-title"), "input", clearCase);
    await tid(page, "track-save").click();
    await waitTag(api, trackId, "title", null);

    await page.reload();
    await tid(page, "app-shell").waitFor({ state: "visible" });
    await tid(page, "track-edit-toggle").click();
    await expect(tid(page, "track-field-title")).toHaveValue("");
  });

  test("[OL-17:ambiguous-no-write] 编码检测入口可达，歧义项不因检测被写入", async ({ page, api }) => {
    const scan = await api.post<{
      rows: Array<{
        track_id: number;
        status: string;
        field: string;
        current: string;
        proposed: string | null;
      }>;
      scanned: number;
      repair: number;
      ambiguous: number;
    }>("/api/encoding/scan", { limit: 2000 });

    // API 双断言：汇总数与实际行一致（歧义行不会混进 repair 集合）
    expect(scan.ambiguous, "歧义计数应与回传行数一致").toBe(
      scan.rows.filter((r) => r.status === "ambiguous").length,
    );
    expect(scan.repair, "可修复计数应与回传行数一致").toBe(
      scan.rows.filter((r) => r.status === "repair").length,
    );

    const ambiguous = scan.rows.find((r) => r.status === "ambiguous" && r.track_id > 0);
    const beforeTicket = ambiguous
      ? await api.get<TrackDetail>(`/api/tracks/${ambiguous.track_id}`)
      : null;

    await page.goto("/encoding");
    await expect(page).toHaveURL(/\/encoding$/);
    await tid(page, "app-shell").waitFor({ state: "visible" });

    if (ambiguous && beforeTicket) {
      await expect
        .poll(
          async () => {
            const after = await api.get<TrackDetail>(`/api/tracks/${ambiguous.track_id}`);
            return JSON.stringify(after.tags) === JSON.stringify(beforeTicket.tags);
          },
          { timeout: 15_000, message: "仅打开检测页不应写入歧义字段" },
        )
        .toBe(true);
    }
  });
});
