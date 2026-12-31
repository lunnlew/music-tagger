/**
 * Iter 2 · 输入/缺口面：缺口追踪（OL-18）与重复文件页（OL-23）。
 *
 * OL-23 的实现一度是 `/duplicates` → `/library?smart=duplicate` 的原地筛选。
 * #491 之后 `/duplicates` 是**真实页面**（三档分组 + A/B 对照），
 * 所以这里断言的是「落到重复页本身」，不再是重定向；
 * 原地筛选仍然保留为曲库的快捷入口，由曲库自己的用例覆盖。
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

  test("[OL-23:no-duplicates] 无重复库打开 /duplicates 停在重复页并给三档空态", async ({ page, api, fixtureLibrary }) => {
    const counts = await api.counts(fixtureLibrary.id);
    expect(counts.duplicate ?? 0, "一次性空库不应有重复组").toBe(0);

    // `/api/duplicates` 是**全局**的（不按库过滤，页面也没有库参数）：同一台一次性
    // server 上，前面用例扫过的库删不掉（有曲目时 DELETE /api/libraries 回 409），
    // 它们的曲目一直留在全局列表里。所以「空态」只能靠打桩安排——与
    // duplicates-fingerprint.spec 同一做法；下面的 API 双断言仍走真实服务端。
    await page.route("**/api/duplicates", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ groups: [], total: 0, exact: [], exact_total: 0, acoustic: [], acoustic_total: 0 }),
      }),
    );

    await page.goto("/library");
    await tid(page, "app-shell").waitFor({ state: "visible" });
    await page.evaluate((id) => localStorage.setItem("mt.library", String(id)), fixtureLibrary.id);

    await page.goto("/duplicates");
    // #491：真实页面，不再重定向到曲库的扁平筛选
    await expect(page).toHaveURL(/\/duplicates$/);
    await tid(page, "app-shell").waitFor({ state: "visible" });
    await expect(tid(page, "duplicates-console")).toBeVisible();
    // 三档都在（空库也要能切），且当前档给的是空态而不是错误态
    await expect(tid(page, "duplicates-error")).toHaveCount(0);
    await expect(tid(page, "duplicates-empty")).toBeVisible();

    // 「按指纹重扫」是验收 2 的动作，空库下也必须可达
    await expect(tid(page, "duplicates-rescan")).toBeVisible();

    // API 双断言：原生 smart=duplicate 列表为空（曲库快捷入口仍保留）
    const dup = await api.get<{ items: unknown[]; total: number }>(
      `/api/tracks?library_id=${fixtureLibrary.id}&offset=0&limit=200&smart=duplicate`,
    );
    expect(dup.items.length).toBe(0);
    expect(dup.total).toBe(0);
  });
});
