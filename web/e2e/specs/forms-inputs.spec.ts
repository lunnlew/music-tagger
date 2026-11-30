/**
 * Iter 2 · 输入/缺口面：缺口追踪（OL-18）与重复文件空态（OL-23）。
 *
 * OL-23 的实现是 /duplicates → /library?smart=duplicate 的原地筛选，
 * 该页面源码不在本迭代可编辑清单内，故只用路由/外壳 + API 真值双断言，
 * 并在交付报告中登记这一覆盖缺口。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import { tid } from "../helpers/selectors";
import type { TestApi } from "../helpers/api";

void MUSIC_DIR;

const GAP_KINDS = [
  "no_cover", "no_album", "no_album_artist", "no_year",
  "no_genre", "no_tags", "orphan_track", "orphan_file",
] as const;

async function currentLibraryId(api: TestApi): Promise<number> {
  const libs = await api.listLibraries();
  expect(libs.length, "fixture server 至少应有一个库").toBeGreaterThan(0);
  return libs[0].id; // LibraryProvider 在没有 mt.library 偏好时用第一个库
}

test.describe("Iter 2 缺口与重复 [OL-18][OL-23]", () => {
  test("[OL-18:empty-kind] 展开 8 类缺口，空类只显示空态且 API 清单为 0", async ({ page, api }) => {
    const libraryId = await currentLibraryId(api);
    const gaps = await api.get<{ counts: Record<string, number> }>(
      `/api/libraries/${libraryId}/gaps`,
    );
    const emptyKind = GAP_KINDS.find((kind) => (gaps.counts[kind] ?? 0) === 0);
    expect(emptyKind, "fixture 库应至少有一个计数为 0 的缺口类").toBeTruthy();

    await page.goto("/gaps");
    await expect(page).toHaveURL(/\/gaps$/);
    await tid(page, "app-shell").waitFor({ state: "visible" });

    for (const kind of GAP_KINDS) {
      await expect(tid(page, `gap-card-${kind}`)).toBeVisible();
    }
    await expect(tid(page, `gap-count-${emptyKind}`)).toHaveText("0");

    await tid(page, `gap-card-${emptyKind}`).click();
    await expect(tid(page, "gaps-list")).toBeVisible();
    await expect(tid(page, "gaps-empty")).toBeVisible();
    await expect(tid(page, "gap-item")).toHaveCount(0);

    // API 双断言：空类确实返回 0 条，不是 UI 自己吞掉了数据
    const items = await api.get<{ items: unknown[] }>(
      `/api/libraries/${libraryId}/gaps/${emptyKind}?limit=200`,
    );
    expect(items.items.length, `缺口类 ${emptyKind} 应为空`).toBe(0);

    // 再点一次收起，保证展开/收起都是同一 testid 驱动的稳定交互
    await tid(page, `gap-card-${emptyKind}`).click();
    await expect(tid(page, "gaps-list")).toHaveCount(0);
  });

  test("[OL-23:no-duplicates] 无重复库打开 /duplicates 落到原地筛选空态", async ({ page, api, fixtureLibrary }) => {
    const counts = await api.counts(fixtureLibrary.id);
    expect(counts.duplicate ?? 0, "一次性空库不应有重复组").toBe(0);

    await page.goto("/library");
    await tid(page, "app-shell").waitFor({ state: "visible" });
    await page.evaluate((id) => localStorage.setItem("mt.library", String(id)), fixtureLibrary.id);

    await page.goto("/duplicates");
    await expect(page).toHaveURL(/\/library\?smart=duplicate$/);
    await tid(page, "app-shell").waitFor({ state: "visible" });
    await expect(tid(page, "scan-all")).toBeVisible();

    // API 双断言：原生 smart=duplicate 列表为空，UI 总数也为 0
    const dup = await api.get<{ items: unknown[]; total: number }>(
      `/api/tracks?library_id=${fixtureLibrary.id}&offset=0&limit=200&smart=duplicate`,
    );
    expect(dup.items.length).toBe(0);
    expect(dup.total).toBe(0);
    await expect(tid(page, "library-total")).toHaveText("0");
  });
});
