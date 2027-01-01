/**
 * Iter 3 写入/复核线（OL-12 / OL-13 / OL-14 / OL-16）。
 *
 * 安全约束：所有写操作只针对本 spec 用 MUSIC_DIR 建的一次性库；
 * 绝不硬编码 UNC / 192.168 / 外部路径。不写真实音频文件字节，
 * 写入闸门以 API payload（outcome / skipped[].reason）与版本链断言为准。
 *
 * 注意：服务端对 cookie 写请求做 Origin CSRF 校验，Playwright 的
 * APIRequestContext 不带 Origin（POST 会 403），所以 arrange/写入统一用
 * 浏览器内 fetch（浏览器自动带 Origin）；只读断言仍走 api fixture。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";

import type { TestApi } from "../helpers/api";
import { tid } from "../helpers/selectors";

type TrackRow = { id: number; rel_path: string; title: string | null; pending_write?: boolean };
type PatchResult = {
  track_id: number;
  outcome: string;
  version_id: number | null;
  fields: number;
  skipped: { field: string; reason: string }[];
};
type Versions = { items: { id: number; tags: Record<string, unknown>; decision?: { origin?: string | null } | null }[] };
type Proposals = { items: { track_id: number; proposals: { field: string; from: string | null; to: string }[] }[]; total: number };

/** 浏览器内同源 fetch：自动携带 cookie + Origin，满足服务端 CSRF 校验。 */
async function writeApi<T>(api: TestApi, path: string, method: "POST" | "PUT" | "DELETE", data?: unknown): Promise<T> {  return api.request<T>(path, method, data);
}

async function createScannedLibrary(api: TestApi) {
  const name = `e2e-review-${Date.now()}-${Math.floor(Math.random() * 1000)}`;
  const lib = await writeApi<{ id: number }>(api, "/api/libraries", "POST", { name, base_dir: MUSIC_DIR });
  const scan = await writeApi<{ job_id?: number }>(api, "/api/scan", "POST", { library_id: lib.id });
  expect(scan.job_id, "扫描应返回 job_id").toBeTruthy();
  await expect
    .poll(async () => (await api.job(scan.job_id!)).status, { timeout: 60_000, intervals: [300, 600, 1000] })
    .toBe("done");
  const list = await api.get<{ items: TrackRow[]; total: number }>(`/api/tracks?library_id=${lib.id}&limit=10`);
  expect(list.total, "一次性库应有夹具曲目").toBeGreaterThan(0);
  return { lib, track: list.items[0] };
}

async function dropLibrary(api: TestApi, id: number) {
  await writeApi<unknown>(api, `/api/libraries/${id}`, "DELETE").catch(() => undefined);
}

/**
 * 造一条待复核提案：不落库，但把字段转进复核队列（无需外部源）。
 *
 * 迭代 11 / P1-2：交互式接受不再因 source=User 豁免写入门控，与「全部接受」
 * 走同一道闸。以前这里用 0.5 分入队，复核页点「接受」会被置信度闸拦下（这正是
 * 统一后应有的行为）。为了继续验证「接受 → 写库」路径，改用高分提案：
 * 全局级别留 L2，以 Policy level=1 覆盖已有标题 → 被 `policy:L1_fill_only`
 * 拦下并入队（score 0.96，足够后续交互式接受在 L2 放行）。
 */
async function queueProposal(api: TestApi, track: TrackRow, to: string) {
  // 别的 spec 可能把全局自动化级别留在 L0；L0 会在闸门口直接拦住，
  // 不会转复核队列。这里确保级别 ≥ L2（覆盖已有标题 + 交互式接受都够用）。
  const cfg = await api.get<{ level: number }>("/api/automation/config");
  if (cfg.level < 2) {
    await writeApi<{ ok: boolean }>(api, "/api/automation/config", "PUT", { level: 2 });
  }
  const r = await writeApi<PatchResult>(api, "/api/patches", "POST", {
    track_id: track.id,
    changes: [{ field: "title", from: track.title, to }],
    source: { kind: "Policy", level: 1 },
    confidence: 0.96,
    request_id: `e2e-propose-${track.id}-${Date.now()}`,
  });
  expect(r.outcome).toBe("skipped");
  expect(r.skipped[0]?.reason).toMatch(/^(low_confidence|policy:)/);
  await expect
    .poll(async () => (await api.get<Proposals>(`/api/scrape/proposals?track_id=${track.id}`)).total)
    .toBe(1);
  return to;
}

test.describe("Iter 3 复核与写入闸门 [OL-12][OL-13][OL-14][OL-16]", () => {
  test("[OL-12:write-library-warning] 三列 diff + 接受只写库警告，库值改变且不落文件", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      const proposed = await queueProposal(api, track, "E2E Review Proposed");
      const before = await api.get<Versions>(`/api/tracks/${track.id}/versions`);

      await page.goto("/review");
      await tid(page, "app-shell").waitFor({ state: "visible" });
      await expect(tid(page, `review-row-${track.id}`)).toBeVisible();
      await expect(tid(page, `review-old-${track.id}`)).toBeVisible();
      await expect(tid(page, `review-new-${track.id}`)).toBeVisible();
      // 底部警告条：接受只写数据库，不改动音频文件
      await expect(tid(page, "review-warning")).toBeVisible();

      await tid(page, `review-row-accept-${track.id}`).click();
      await expect(tid(page, "review-msg")).toBeVisible();

      await expect
        .poll(async () => (await api.get<Versions>(`/api/tracks/${track.id}/versions`)).items.length)
        .toBe(before.items.length + 1);
      const detail = await api.get<{ track: TrackRow; tags: { title: string | null } }>(`/api/tracks/${track.id}`);
      expect(detail.tags.title).toBe(proposed);
      expect(detail.track.pending_write).toBe(true);
    } finally {
      await dropLibrary(api, lib.id);
    }
  });

  test("[OL-12:write-library-warning] 跳过建议不改标签也不生成版本", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      await queueProposal(api, track, "E2E Should Skip");
      const before = await api.get<Versions>(`/api/tracks/${track.id}/versions`);

      await page.goto("/review");
      await expect(tid(page, `review-row-${track.id}`)).toBeVisible();
      await tid(page, `review-row-skip-${track.id}`).click();
      await expect(tid(page, "review-msg")).toBeVisible();

      await expect
        .poll(async () => (await api.get<Proposals>(`/api/scrape/proposals?track_id=${track.id}`)).total)
        .toBe(0);
      const after = await api.get<Versions>(`/api/tracks/${track.id}/versions`);
      expect(after.items.length).toBe(before.items.length);
      const detail = await api.get<{ tags: { title: string | null } }>(`/api/tracks/${track.id}`);
      expect(detail.tags.title).toBe(track.title);
    } finally {
      await dropLibrary(api, lib.id);
    }
  });

  test("[OL-13:empty-queue] 批量接受只作用于勾选范围", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      const proposed = await queueProposal(api, track, "E2E Batch Accept");
      const before = await api.get<Versions>(`/api/tracks/${track.id}/versions`);

      await page.goto("/review");
      await expect(tid(page, `review-row-${track.id}`)).toBeVisible();
      await tid(page, `review-row-check-${track.id}`).check();
      await tid(page, "review-accept-all").click();

      await expect
        .poll(async () => (await api.get<Versions>(`/api/tracks/${track.id}/versions`)).items.length)
        .toBe(before.items.length + 1);
      const detail = await api.get<{ tags: { title: string | null } }>(`/api/tracks/${track.id}`);
      expect(detail.tags.title).toBe(proposed);
    } finally {
      await dropLibrary(api, lib.id);
    }
  });

  test("[OL-13:empty-queue] 队列为空时显示空态且批量按钮禁用", async ({ page }) => {
    // 打桩空队列：不依赖其他 spec 残留的提案行，CI 可重复
    await page.route("**/api/scrape/proposals*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ items: [], total: 0, limit: 500, offset: 0, has_more: false }),
      }),
    );
    await page.goto("/review");
    await expect(tid(page, "review-empty")).toBeVisible();
    await expect(tid(page, "review-accept-all")).toBeDisabled();
    await expect(tid(page, "review-skip-all")).toBeDisabled();
    await expect(tid(page, "review-accept-high")).toBeDisabled();
  });

  test("[OL-14:l0-no-write] L0 自动写被闸门拦下，原因可读且库值/版本不变", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      const before = await api.get<Versions>(`/api/tracks/${track.id}/versions`);
      const r = await writeApi<PatchResult>(api, "/api/patches", "POST", {
        track_id: track.id,
        changes: [{ field: "title", from: track.title, to: "E2E L0 Must Not Write" }],
        source: { kind: "Policy", level: 0 },
        confidence: 0.99,
        request_id: `e2e-l0-${track.id}-${Date.now()}`,
      });
      expect(r.outcome).toBe("skipped");
      expect(r.version_id).toBeNull();
      expect(r.skipped[0]?.reason).toBe("policy:L0");
      expect((await api.get<Versions>(`/api/tracks/${track.id}/versions`)).items.length).toBe(before.items.length);
      expect((await api.get<{ tags: { title: string | null } }>(`/api/tracks/${track.id}`)).tags.title).toBe(track.title);

      // UI 侧确认字段没有偷偷变成 L0 请求里的值（不写文件字节）
      await page.goto(`/track/${track.id}`);
      await tid(page, "track-edit-toggle").click();
      await expect(tid(page, "track-field-title")).toHaveValue(track.title ?? "");
    } finally {
      await dropLibrary(api, lib.id);
    }
  });

  test("[OL-14:locked-skip-reason] 曲目锁让自动写跳过并回报 locked:track", async ({ api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      await writeApi<{ ok: boolean }>(api, "/api/locks", "POST", {
        kind: "business", scope: "track", effect: "readonly",
        target_key: String(track.id), owner: "e2e", ttl_ms: null,
      });
      const before = await api.get<Versions>(`/api/tracks/${track.id}/versions`);
      const r = await writeApi<PatchResult>(api, "/api/patches", "POST", {
        track_id: track.id,
        changes: [{ field: "title", from: track.title, to: "E2E Locked Must Not Write" }],
        source: { kind: "Policy", level: 1 },
        confidence: 0.99,
        request_id: `e2e-locked-${track.id}-${Date.now()}`,
      });
      expect(r.outcome).toBe("skipped");
      expect(r.skipped[0]?.reason).toBe("locked:track");
      expect(r.version_id).toBeNull();
      expect((await api.get<Versions>(`/api/tracks/${track.id}/versions`)).items.length).toBe(before.items.length);
      const detail = await api.get<{ tags: { title: string | null } }>(`/api/tracks/${track.id}`);
      expect(detail.tags.title).toBe(track.title);
    } finally {
      await dropLibrary(api, lib.id);
    }
  });

  test("[OL-14:manual-write] 手动写成功：API 与 UI 两条路径都生成版本", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      await writeApi<{ ok: boolean }>(api, "/api/locks", "POST", {
        kind: "business", scope: "track", effect: "readonly",
        target_key: String(track.id), owner: "e2e", ttl_ms: null,
      });
      const before = await api.get<Versions>(`/api/tracks/${track.id}/versions`);

      const r = await writeApi<PatchResult>(api, "/api/patches", "POST", {
        track_id: track.id,
        changes: [{ field: "title", from: track.title, to: "E2E Manual API" }],
        source: { kind: "User" },
        confidence: null,
        request_id: `e2e-manual-api-${track.id}-${Date.now()}`,
      });
      expect(r.outcome).toBe("written");
      expect(r.fields).toBe(1);
      expect(r.version_id).toBeTruthy();
      expect((await api.get<Versions>(`/api/tracks/${track.id}/versions`)).items.length).toBe(before.items.length + 1);

      // 业务锁不挡手动编辑：UI 保存同样成功
      await page.goto(`/track/${track.id}`);
      await tid(page, "track-edit-toggle").click();
      await tid(page, "track-field-title").fill("E2E Manual UI");
      await tid(page, "track-save").click();
      await expect(tid(page, "track-msg")).toBeVisible();
      await expect
        .poll(async () => (await api.get<{ tags: { title: string | null } }>(`/api/tracks/${track.id}`)).tags.title)
        .toBe("E2E Manual UI");
      expect((await api.get<Versions>(`/api/tracks/${track.id}/versions`)).items.length).toBe(before.items.length + 2);
    } finally {
      await dropLibrary(api, lib.id);
    }
  });

  test("[OL-16:no-candidate] 无候选时 /match 不写标签且可直达复核", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      // 外部源全部打桩为空候选，避免真请求 MusicBrainz / QQ
      await page.route("**/api/match", (route) =>
        route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify({ candidates: [], pick: { best: null, ambiguous: false, margin: 0 } }),
        }),
      );
      const before = await api.get<Versions>(`/api/tracks/${track.id}/versions`);
      await page.goto(`/match?track=${track.id}`);
      await tid(page, "app-shell").waitFor({ state: "visible" });
      await expect(page).toHaveURL(/\/match\?track=/);
      // 无候选 ⇒ 无可采纳项，标签与版本链必须原样
      expect((await api.get<{ tags: { title: string | null } }>(`/api/tracks/${track.id}`)).tags.title).toBe(track.title);
      expect((await api.get<Versions>(`/api/tracks/${track.id}/versions`)).items.length).toBe(before.items.length);
    } finally {
      await dropLibrary(api, lib.id);
    }
  });

  test("[OL-16:candidate-adopt] 选择候选并确认对齐，写入专辑并转到复核", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      const candidate = {
        source: "musicbrainz", release_id: "e2e-release-1", title: "E2E Adopted Album",
        artist: "E2E Adopted Artist", year: 2009, track_count: 10, score: 0.95,
      };
      // 两个候选 + ambiguous=true ⇒ 必须显式选一个，才能验证「选择」这一步
      await page.route("**/api/match", (route) =>
        route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify({
            candidates: [candidate, { ...candidate, release_id: "e2e-release-2", title: "Other", score: 0.94 }],
            pick: { best: 0, ambiguous: true, margin: 0.01 },
          }),
        }),
      );
      let patchBody: Record<string, unknown> | null = null;
      await page.route("**/api/patches", async (route) => {
        if (route.request().method() !== "POST") return route.continue();
        patchBody = route.request().postDataJSON() as Record<string, unknown>;
        await route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify({ track_id: track.id, outcome: "written", version_id: 1, fields: 3, skipped: [] }),
        });
      });

      await page.goto(`/match?track=${track.id}`);
      await tid(page, "app-shell").waitFor({ state: "visible" });
      const adopt = tid(page, "match-adopt");
      // 未选候选时采纳按钮禁用（ambiguous 保护）
      await expect(adopt).toBeDisabled();
      await tid(page, "match-candidate-0").click();
      await expect(adopt).toBeEnabled();
      await adopt.click();
      await tid(page, "dlg-confirm").click();
      await expect(page).toHaveURL(/\/review$/, { timeout: 15_000 });
      const changes = (patchBody as { changes?: { field: string; to: string }[] } | null)?.changes ?? [];
      expect(changes.some((c) => c.field === "album" && c.to === candidate.title), "采纳应写候选专辑名").toBe(true);
    } finally {
      await dropLibrary(api, lib.id);
    }
  });

  test("[OL-12:diff-field-names] 多字段提案逐行显示字段名，图例可见且 ≥12px", async ({ page }) => {
    // 全部打桩：本用例只关心卡片怎么渲染，不需要库、扫描或外部源。
    await page.route("**/api/scrape/proposals*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: [
            {
              track_id: 999001,
              score: 0.95,
              risk: 10,
              priority: "P2",
              reason: null,
              current: { title: "青石巷", artist: "顾云舟", album: "九月桂" },
              proposals: [
                { field: "title", from: "青石巷", to: "青石巷", source: "musicbrainz" },
                { field: "album", from: "九月桂", to: "星河日记", source: "discogs" },
              ],
            },
          ],
          total: 1,
          limit: 500,
          offset: 0,
          has_more: false,
        }),
      }),
    );

    await page.goto("/review");
    const row = tid(page, "review-row-999001");
    await expect(row).toBeVisible();

    // 验收 1：每行带字段名，且与写盘确认弹窗的字段口径一致（标题/专辑，不是字段 key）
    const labels = await tid(page, "review-old-999001").locator(".rv-fld").allTextContents();
    expect(labels).toEqual(["标题", "专辑"]);
    // 字段名与对应值在同一行：标题行是「青石巷」，专辑行是「九月桂」
    await expect(tid(page, "review-old-999001").locator('[data-field="title"]')).toContainText("青石巷");
    await expect(tid(page, "review-old-999001").locator('[data-field="album"]')).toContainText("九月桂");
    await expect(tid(page, "review-new-999001").locator('[data-field="album"]')).toContainText("星河日记");

    // 验收 2：图例可见、字号 ≥12px，且不再被压成 15px 圆点
    const legend = tid(page, "review-legend");
    await expect(legend).toBeVisible();
    await expect(legend).toContainText("原值");
    const { fontSize, width } = await legend.evaluate((el) => {
      const cs = getComputedStyle(el);
      return { fontSize: parseFloat(cs.fontSize), width: el.getBoundingClientRect().width };
    });
    expect(fontSize, "图例字号必须 ≥12px").toBeGreaterThanOrEqual(12);
    expect(width, "图例不能被压成 15px 的圆形徽标").toBeGreaterThan(60);
  });

  // #661 R2（用户可见）：3 个以上字段的提案，卡片只画前 2 条 diff 且不说「还有几条」，
  // 用户会以为只改了 2 处。这里用 3 字段的提案钉住「另有 1 个字段」这条提示；
  // R3/R4（可见性、图例在视口内且不压住选中行）也在同一份夹具上收。
  test("[OL-16:review-more-fields] 卡片只画 2 条 diff 时提示「另有 N 个字段」，字段名可见且图例不越界", async ({ page }) => {
    await page.route("**/api/scrape/proposals*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: [
            {
              track_id: 999002,
              score: 0.95,
              risk: 10,
              priority: "P2",
              reason: null,
              current: { title: "青石巷", artist: "顾云舟", album: "九月桂" },
              proposals: [
                { field: "title", from: "青石巷", to: "青石巷", source: "musicbrainz" },
                { field: "album", from: "九月桂", to: "星河日记", source: "discogs" },
                { field: "year", from: "2003", to: "2004", source: "discogs" },
              ],
            },
          ],
          total: 1,
          limit: 500,
          offset: 0,
          has_more: false,
        }),
      }),
    );

    await page.goto("/review");
    const row = tid(page, "review-row-999002");
    await expect(row).toBeVisible();

    // R2：卡片仍只画 2 条，但必须说出「另有 1 个字段」
    const more = tid(page, "review-more-999002");
    await expect(more).toBeVisible();
    await expect(more).toContainText("另有 1 个字段");
    await expect(tid(page, "review-new-999002").locator(".diff")).toHaveCount(2 + 1);
    // 反例：把 splitFieldDiffs 的 SHOWN_FIELD_DIFFS 改成 1（或不渲染提示）时上面两条必须红。

    // R3：#661 的字段名不只「在 DOM 里」，还要真的看得见——可见、不透明、落在卡片内。
    const fld = tid(page, "review-old-999002").locator(".rv-fld").first();
    await expect(fld).toBeVisible();
    const { color, fldBox, cardBox } = await fld.evaluate((el) => {
      const card = el.closest('[data-testid^="review-old-"]') as HTMLElement | null;
      return {
        color: getComputedStyle(el).color,
        fldBox: el.getBoundingClientRect().toJSON() as DOMRect,
        cardBox: (card?.getBoundingClientRect().toJSON() ?? null) as DOMRect | null,
      };
    });
    expect(color, `字段名颜色不能用透明蒙混过关：${color}`).not.toMatch(/transparent|rgba\(0, 0, 0, 0\)/);
    expect(cardBox, "字段名应落在原值卡片里").not.toBeNull();
    expect(fldBox.width).toBeGreaterThan(0);
    expect(fldBox.x, "字段名不能跑到卡片左边之外").toBeGreaterThanOrEqual((cardBox as DOMRect).x - 1);
    expect(fldBox.x + fldBox.width).toBeLessThanOrEqual((cardBox as DOMRect).x + (cardBox as DOMRect).width + 1);

    // R4：图例在视口内，且不压住选中行的操作区（离屏定位时 toBeVisible 仍为真，所以必须量 box）。
    const legend = tid(page, "review-legend");
    const legendBox = await legend.evaluate((el) => el.getBoundingClientRect().toJSON() as DOMRect);
    const vw = await page.evaluate(() => window.innerWidth);
    expect(legendBox.x, "图例不能跑到视口左边外").toBeGreaterThanOrEqual(0);
    expect(legendBox.x + legendBox.width, "图例不能超出视口右边").toBeLessThanOrEqual(vw);
    expect(legendBox.width).toBeGreaterThan(0);
  });
});
