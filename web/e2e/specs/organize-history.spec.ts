/**
 * Iter 3 历史回退与整理归档（OL-15 / OL-19）。
 *
 * 危险操作只在用 MUSIC_DIR 建的一次性库上执行；整理归档的移动在 finally
 * 里强制 reverse，避免把夹具文件留在别处。只读断言走 api fixture，
 * 写操作走浏览器同源 fetch（服务端 cookie 写请求要求 Origin）。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import fs from "node:fs";
import path from "node:path";

import type { TestApi } from "../helpers/api";
import { tid } from "../helpers/selectors";

/**
 * 预览统计条的口径 oracle：直接用**同一次预演**的 API 结果算出来。
 *
 * 预演是**全局**的（`plan_organize` 不按库过滤），同一台 e2e 服务端上还留着别的
 * 用例建的曲目，所以不能把「冲突 0 首」写死——写死的数字会因为别人的夹具而假红。
 * 这里断言的是「界面上那几个数字 == 这次预演的真实分布」。
 *
 * 但只有这一步还不够：读数会**过时**。界面自己也发一次预演请求，若在它之后
 * 库里又多了曲目（复用服务端上很常见），拿早先那次预演去比就会假红。所以下面的
 * `expectUiCountsMatchPlan` 是「重新取一次预演 → 再比界面」，并包在 `expect.poll`
 * 里等它收敛。
 */
function planCounts(rows: PlanRow[], strategy = "skip") {
  const keepBoth = strategy === "keep-both";
  const movable = rows.filter(
    (r) => r.status === "ok" || (keepBoth && r.status === "keep-both"),
  ).length;
  const skippedConflict = rows.filter(
    (r) => r.status === "skip-exists" || r.status === "skip-conflict",
  ).length;
  const conflict = keepBoth
    ? rows.filter((r) => r.status === "keep-both").length
    : skippedConflict;
  return { movable, conflict, skipped: rows.length - movable - skippedConflict };
}

/**
 * 统计条必须和「此刻」的真实预演分布一致。
 *
 * 为什么用 poll：预演是全局的，复用服务端上别处随时可能建/删曲目；界面数字与
 * API 读数之间只要有先后差，直接 `toHaveText` 就会假红。收敛判据是「两者相等」，
 * 不是「等于某个常量」——所以残留曲目多少都不影响结论。
 *
 * 返回字符串而不是布尔：超时信息里能直接看到两边各自的数字（排障用）。
 */
async function expectUiCountsMatchPlan(
  api: TestApi,
  page: import("playwright").Page,
  template: string,
  strategy = "skip",
) {
  await expect
    .poll(
      async () => {
        const fresh = await writeApi<Plan>(api, "/api/organize/plan", "POST", { template, strategy });
        const want = planCounts(fresh.rows, strategy);
        const uiConflict = (await tid(page, "org-conflict-count").innerText()).trim();
        const uiMovable = (await tid(page, "org-move-count").innerText()).trim();
        // 后台补标签会改变全局预演分布；UI 只在挂载/模板变化时取 plan。
        // app 关闭了 refetchOnWindowFocus，这里用模板输入触发 query key 变化再切回，
        // 让 React Query 对原模板重新请求一次 plan（用户可做的真实操作）。
        if (uiConflict !== String(want.conflict) || uiMovable !== String(want.movable)) {
          await tid(page, "org-template").fill(`${template} `);
          await tid(page, "org-template").fill(template);
        }
        return `冲突 ${uiConflict}/${want.conflict} 可移动 ${uiMovable}/${want.movable}`;
      },
      { timeout: 20_000, intervals: [300, 600, 1000] },
    )
    .toMatch(/^冲突 (\d+)\/\1 可移动 (\d+)\/\2$/);
}

type TrackRow = { id: number; rel_path: string; title: string | null };
type PatchResult = { outcome: string; version_id: number | null; fields: number };
type Versions = { items: { id: number; tags: Record<string, unknown> }[] };
type PlanRow = { track_id: number; old_rel: string; new_rel: string; status: string };
type Plan = { rows: PlanRow[]; ok: number };

/**
 * MUSIC_DIR 是**服务端**看到的路径（服务端可能跑在容器里，默认 `/music`）。
 * 用例自己要复制/删除夹具文件时用宿主侧路径：本机把服务端挂在容器里时两者不同，
 * 由 `MT_TEST_MUSIC_HOST_DIR` 指明；同机裸跑时缺省等于 `MUSIC_DIR`。
 *
 * 为什么必须区分：`base_dir` 要传给服务端（容器路径），而 `fs.copyFileSync`
 * 是 Playwright 进程（宿主）在跑。用同一个字符串，必然一边失败。
 */
const HOST_MUSIC_DIR = process.env.MT_TEST_MUSIC_HOST_DIR || MUSIC_DIR;

async function writeApi<T>(api: TestApi, path: string, method: "POST" | "PUT" | "DELETE", data?: unknown): Promise<T> {  return api.request<T>(path, method, data);
}

async function createScannedLibrary(api: TestApi) {
  const name = `e2e-orghist-${Date.now()}-${Math.floor(Math.random() * 1000)}`;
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

async function patchTitle(api: TestApi, track: TrackRow, to: string) {
  const r = await writeApi<PatchResult>(api, "/api/patches", "POST", {
    track_id: track.id,
    changes: [{ field: "title", from: track.title, to }],
    source: { kind: "User" },
    confidence: null,
    request_id: `e2e-orghist-${track.id}-${Date.now()}-${Math.floor(Math.random() * 1000)}`,
  });
  expect(r.outcome).toBe("written");
}

/**
 * 整理预演只统计「有当前标签版本」的曲目（扫描的推断值不建版本，T90）。
 * 缺 artist/album 会落 skip-missing-field，所以在整理前先补出完整三字段。
 */
async function patchFullTags(api: TestApi, track: TrackRow, title: string): Promise<TrackRow> {
  const r = await writeApi<PatchResult>(api, "/api/patches", "POST", {
    track_id: track.id,
    changes: [
      { field: "title", from: track.title, to: title },
      { field: "artist", from: null, to: "E2E Artist" },
      { field: "album", from: null, to: "E2E Album" },
    ],
    source: { kind: "User" },
    confidence: null,
    request_id: `e2e-orgtags-${track.id}-${Date.now()}-${Math.floor(Math.random() * 1000)}`,
  });
  expect(r.outcome).toBe("written");
  const detail = await api.get<{ track: TrackRow }>(`/api/tracks/${track.id}`);
  return detail.track;
}

/**
 * #498 验收 5：整理归档的默认模板在**没有碟号**时不该留下字面量 `-`。
 *
 * 现场：单碟专辑（很常见）的曲目没有 `disc_no`，旧默认模板
 * `.../{disc:02}-{track:02} {title}` 渲染成 `-01 晴天.flac`——以破折号开头的畸形
 * 文件名，用户点「移动」后磁盘上就真长这样。修法是把年份与碟号连同分隔符收进条件段。
 *
 * 这里不填模板（用页面默认值），走一次真实扫描 + 补标签，然后断言预览里的目标路径。
 * 单独复制一份夹具文件，避免与共享 MUSIC_DIR 里的同名曲目抢同一个目标路径。
 */
async function patchOrganizeFields(
  api: TestApi,
  track: TrackRow,
  fields: Array<{ field: string; to: string }>,
): Promise<void> {
  const r = await writeApi<PatchResult>(api, "/api/patches", "POST", {
    track_id: track.id,
    changes: fields.map((f) => ({ field: f.field, from: null, to: f.to })),
    source: { kind: "User" },
    confidence: null,
    request_id: `e2e-orgdisc-${track.id}-${Date.now()}-${Math.floor(Math.random() * 1000)}`,
  });
  expect(r.outcome).toBe("written");
}

test.describe("#498 整理默认模板", () => {
  test("[OL-19:default-template-no-disc-dash] 默认模板不给无碟号曲目生成 `-01` 前缀", async ({ page, api }) => {
    const unique = `e2e-nodisc-${Date.now()}.flac`;
    const uniquePath = path.join(HOST_MUSIC_DIR, unique);
    fs.copyFileSync(path.join(HOST_MUSIC_DIR, "alpha01.flac"), uniquePath);

    const lib = await writeApi<{ id: number }>(api, "/api/libraries", "POST", {
      name: `e2e-nodisc-${Date.now()}`,
      base_dir: MUSIC_DIR,
    });
    try {
      const scan = await writeApi<{ job_id?: number }>(api, "/api/scan", "POST", { library_id: lib.id });
      await expect
        .poll(async () => (await api.job(scan.job_id!)).status, { timeout: 60_000, intervals: [300, 600, 1000] })
        .toBe("done");
      const list = await api.get<{ items: TrackRow[] }>(`/api/tracks?library_id=${lib.id}&limit=50`);
      const track = list.items.find((t) => t.rel_path === unique);
      expect(track, `扫描应收录唯一文件 ${unique}`).toBeTruthy();

      // 整理预演要求 title/artist/album 齐全；碟号**故意不设**，曲序显式设为 1。
      await patchOrganizeFields(api, track!, [
        { field: "title", to: "E2E No Disc" },
        { field: "artist", to: "E2E Artist" },
        { field: "album", to: "E2E Album" },
        { field: "year", to: "2003" },
        { field: "track_no", to: "1" },
      ]);
      const detail = await api.get<{ tags: { disc_no: number | null; track_no: number | null } }>(
        `/api/tracks/${track!.id}`,
      );
      expect(detail.tags.disc_no, "夹具曲目不应带碟号（否则测不到该分支）").toBeNull();
      expect(detail.tags.track_no).toBe(1);

      await page.addInitScript((id) => localStorage.setItem("mt.library", String(id)), lib.id);
      await page.goto("/organize");
      await tid(page, "app-shell").waitFor({ state: "visible" });

      // 不填模板 = 用页面默认值（与后端 DEFAULT_TEMPLATE 同源）
      const row = tid(page, `org-preview-row-${track!.id}`);
      await expect(row).toBeVisible();
      const target = (await row.locator("td.now").innerText()).trim();
      expect(target, `目标路径：${target}`).toContain("E2E Album/01 E2E No Disc.flac");
      expect(target, `目标路径不应有 \`-01\` 这类以破折号开头的文件名：${target}`).not.toContain("-01");
    } finally {
      await dropLibrary(api, lib.id);
      if (fs.existsSync(uniquePath)) fs.rmSync(uniquePath, { force: true });
    }
  });
});

/**
 * #1030：整理页的「保留两份」策略端到端。
 *
 * 目标路径已被同名文件占用时，选 keep-both 后：
 *   ① 预览状态从「冲突」变成「保留两份」，统计条按 keep-both 口径（可移动含 keep-both）；
 *   ② 执行后原目标文件不被覆盖、曲目落到唯一的 `(2)` 文件名；
 *   ③ 「恢复上次」能把曲目还原回原路径，且原目标文件仍在。
 */
test.describe("Iter 3 整理策略 [#1030]", () => {
  test("[OL-19:keep-both] 冲突目标按「保留两份」执行，唯一化不改原文件且可反向", async ({ page, api }) => {
    const stamp = `${Date.now()}-${Math.floor(Math.random() * 1000)}`;
    const srcRel = `e2e-org-kb-src-${stamp}.flac`;
    const takenRel = `e2e-org-kb-taken-${stamp}.flac`;
    const takenStem = takenRel.replace(/\.flac$/, "");
    const srcPath = path.join(HOST_MUSIC_DIR, srcRel);
    const takenPath = path.join(HOST_MUSIC_DIR, takenRel);
    fs.copyFileSync(path.join(HOST_MUSIC_DIR, "alpha01.flac"), srcPath);
    fs.copyFileSync(path.join(HOST_MUSIC_DIR, "alpha01.flac"), takenPath);

    const lib = await writeApi<{ id: number }>(api, "/api/libraries", "POST", {
      name: `e2e-orgkb-${stamp}`,
      base_dir: MUSIC_DIR,
    });
    let track: TrackRow | undefined;
    let reversed = false;
    try {
      const scan = await writeApi<{ job_id?: number }>(api, "/api/scan", "POST", { library_id: lib.id });
      await expect
        .poll(async () => (await api.job(scan.job_id!)).status, { timeout: 60_000, intervals: [300, 600, 1000] })
        .toBe("done");
      const list = await api.get<{ items: TrackRow[] }>(`/api/tracks?library_id=${lib.id}&limit=50`);
      track = list.items.find((t) => t.rel_path === srcRel);
      expect(track, `扫描应收录 ${srcRel}`).toBeTruthy();
      await patchFullTags(api, track!, takenStem);

      const template = `{title}.flac`;
      await page.addInitScript((id) => localStorage.setItem("mt.library", String(id)), lib.id);
      await page.goto("/organize");
      await tid(page, "app-shell").waitFor({ state: "visible" });
      await tid(page, "org-template").fill(template);
      await expect(tid(page, `org-preview-row-${track!.id}`)).toBeVisible();
      // 默认跳过：显示冲突，且下拉里不再有未实现的 overwrite。
      await expect(tid(page, `org-preview-status-${track!.id}`)).toHaveText("冲突");
      await expect(tid(page, "org-strategy")).toHaveValue("skip");
      const optionValues = await tid(page, "org-strategy").locator("option").evaluateAll((els) =>
        els.map((e) => (e as HTMLOptionElement).value),
      );
      expect(optionValues).toEqual(["skip", "keep-both"]);
      await expectUiCountsMatchPlan(api, page, template);

      // 切到「保留两份」：同一行变成「保留两份」，按钮可用。
      await tid(page, "org-strategy").selectOption("keep-both");
      await expect(tid(page, `org-preview-status-${track!.id}`)).toHaveText("保留两份");
      // 预览「将变成」列直接显示唯一化后的真实落点（#1083/R138），与执行结果一致。
      await expect(tid(page, `org-preview-row-${track!.id}`)).toContainText(`${takenStem} (2).flac`);
      await expectUiCountsMatchPlan(api, page, template, "keep-both");
      await expect(tid(page, "org-apply")).toBeEnabled();
      await tid(page, "org-apply").click();
      await expect(tid(page, "org-msg")).toContainText("已移动");

      const uniqueRel = `${takenStem} (2).flac`;
      await expect
        .poll(async () => (await api.get<{ track: TrackRow }>(`/api/tracks/${track!.id}`)).track.rel_path)
        .toBe(uniqueRel);
      expect(fs.existsSync(takenPath), "原目标文件必须仍在（不能被覆盖）").toBe(true);
      expect(fs.existsSync(path.join(HOST_MUSIC_DIR, uniqueRel)), "唯一化后的文件应存在").toBe(true);

      // 反向：曲目回到原路径，唯一化文件消失，原目标文件仍在。
      await tid(page, "org-reverse").click();
      await expect
        .poll(async () => (await api.get<{ track: TrackRow }>(`/api/tracks/${track!.id}`)).track.rel_path)
        .toBe(srcRel);
      reversed = true;
      expect(fs.existsSync(path.join(HOST_MUSIC_DIR, uniqueRel))).toBe(false);
      expect(fs.existsSync(takenPath)).toBe(true);
    } finally {
      if (!reversed) {
        await writeApi<unknown>(api, "/api/organize/reverse", "POST").catch(() => undefined);
      }
      await dropLibrary(api, lib.id);
      for (const p of [srcPath, takenPath, path.join(HOST_MUSIC_DIR, `${takenStem} (2).flac`)]) {
        if (fs.existsSync(p)) fs.rmSync(p, { force: true });
      }
    }
  });
});
test.describe("Iter 3 历史回退与整理 [OL-15][OL-19]", () => {
  test("[OL-15:cancel-confirm] 版本链递增；取消回退不改库，确认回退生成新版本", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      const firstTitle = "E2E History V2";
      const secondTitle = "E2E History V3";
      await patchTitle(api, track, firstTitle);
      await patchTitle(api, track, secondTitle);

      const versions = await api.get<Versions>(`/api/tracks/${track.id}/versions`);
      // 扫描只落推断值、不建版本（T90）；两次手动补丁 = 2 个版本
      expect(versions.items.length).toBeGreaterThanOrEqual(2);
      const current = versions.items[0];
      const target = versions.items[1];
      expect(current.tags.title).toBe(secondTitle);
      expect(target.tags.title).toBe(firstTitle);

      await page.goto(`/history?track=${track.id}`);
      await tid(page, "app-shell").waitFor({ state: "visible" });
      await expect(tid(page, `history-version-${target.id}`)).toBeVisible();

      // 取消二次确认：不回退、不生成版本
      await tid(page, `history-revert-${target.id}`).click();
      await expect(tid(page, "history-confirm-panel")).toBeVisible();
      await tid(page, "history-cancel").click();
      await expect(tid(page, "history-confirm-panel")).toHaveCount(0);
      expect((await api.get<Versions>(`/api/tracks/${track.id}/versions`)).items.length).toBe(versions.items.length);
      expect((await api.get<{ tags: { title: string | null } }>(`/api/tracks/${track.id}`)).tags.title).toBe(secondTitle);

      // 确认二次确认：回退到目标版本，并把当前状态追加为新版本（版本链 +1）
      await tid(page, `history-revert-${target.id}`).click();
      await tid(page, "history-confirm").click();
      await expect
        .poll(async () => (await api.get<Versions>(`/api/tracks/${track.id}/versions`)).items.length)
        .toBe(versions.items.length + 1);
      expect((await api.get<{ tags: { title: string | null } }>(`/api/tracks/${track.id}`)).tags.title).toBe(firstTitle);
    } finally {
      await dropLibrary(api, lib.id);
    }
  });

  /**
   * #518 第 1 条：模板算出的目标**就是当前路径**时，不是冲突而是「已就位」。
   *
   * 旧断言写的是 `skip-exists`：那时 organize 只按「目标路径在磁盘上存在」判冲突，
   * 于是「已经在这个位置」的曲目被当成冲突，用户看到「N 首冲突、0 首将移动」，
   * 执行后又被 `apply_organize` 判 `skip-in-place`——预览与执行两套口径（#483 现象）。
   * #514-3 已把口径改成 skip-in-place，这里把预览侧也钉住：状态是 skip-in-place、
   * 徽标「已就位」、且**不计入冲突数**。
   *
   * 用唯一文件名复制一份夹具：预演是全局的，若用 alpha01.flac 这类公共文件，
   * 别的库残留的同名曲目会把这一行挤成 skip-conflict（同一 (库根, 目标) 组内只留一首）。
   */
  test("[OL-19:in-place-preview] 目标即当前路径的曲目显示「已就位」，不算冲突", async ({ page, api }) => {
    const stamp = `${Date.now()}-${Math.floor(Math.random() * 1000)}`;
    const rel = `e2e-org-inplace-${stamp}.flac`;
    const abs = path.join(HOST_MUSIC_DIR, rel);
    fs.copyFileSync(path.join(HOST_MUSIC_DIR, "alpha01.flac"), abs);

    const lib = await writeApi<{ id: number }>(api, "/api/libraries", "POST", {
      name: `e2e-orginplace-${stamp}`,
      base_dir: MUSIC_DIR,
    });
    let track: TrackRow | undefined;
    try {
      const scan = await writeApi<{ job_id?: number }>(api, "/api/scan", "POST", { library_id: lib.id });
      await expect
        .poll(async () => (await api.job(scan.job_id!)).status, { timeout: 60_000, intervals: [300, 600, 1000] })
        .toBe("done");
      const list = await api.get<{ items: TrackRow[] }>(`/api/tracks?library_id=${lib.id}&limit=50`);
      track = list.items.find((t) => t.rel_path === rel);
      expect(track, `扫描应收录 ${rel}`).toBeTruthy();

      // 标题就是文件名主干 ⇒ 模板 `{title}.flac` 算出的目标 == 当前 rel_path
      const stem = rel.replace(/\.flac$/, "");
      await patchFullTags(api, track!, stem);

      const template = `{title}.flac`;
      const plan = await writeApi<Plan>(api, "/api/organize/plan", "POST", { template });
      const row = plan.rows.find((r) => r.track_id === track!.id);
      expect(row, `预演里应有 ${rel} 这一行`).toBeTruthy();
      // 前置条件：目标与当前路径相同（否则这条用例测的不是「已就位」）
      expect(row!.new_rel, "本用例要求目标路径等于当前路径").toBe(rel);
      expect(row!.old_rel).toBe(rel);
      expect(row!.status, `目标就是当前路径，应判已就位而不是冲突`).toBe("skip-in-place");

      const trackId = track!.id;
      await page.addInitScript((id) => localStorage.setItem("mt.library", String(id)), lib.id);
      await page.goto("/organize");
      await tid(page, "app-shell").waitFor({ state: "visible" });
      await tid(page, "org-template").fill(template);
      await expect(tid(page, `org-preview-row-${trackId}`)).toBeVisible();
      // 徽标说的是「已就位」，不是「冲突」
      await expect(tid(page, `org-preview-status-${trackId}`)).toHaveText("已就位");
      await expect(tid(page, "org-strategy")).toHaveValue("skip");
      // 统计条与「此刻」的真实预演分布一致 ⇒ 这一行落在「跳过」，没被算进「冲突」
      await expectUiCountsMatchPlan(api, page, template);
    } finally {
      await dropLibrary(api, lib.id);
      if (fs.existsSync(abs)) fs.rmSync(abs, { force: true });
    }
  });

  /**
   * 与上一条互补：目标路径**不等于**当前路径，但那个文件已经存在 —— 这才是真冲突。
   *
   * 保留这条是为了不让「已就位」的口径把真冲突一起吃掉：若把判据写成
   * 「只要目标在磁盘上存在就算已就位」，这条会红。
   */
  test("[OL-19:conflict-preview] 目标路径不同但文件已存在，仍判冲突并默认跳过", async ({ page, api }) => {
    // 独占两个文件名，避免与其它用例抢同一个目标
    const stamp = `${Date.now()}-${Math.floor(Math.random() * 1000)}`;
    const srcRel = `e2e-org-src-${stamp}.flac`;
    const takenRel = `e2e-org-taken-${stamp}.flac`;
    const srcPath = path.join(HOST_MUSIC_DIR, srcRel);
    const takenPath = path.join(HOST_MUSIC_DIR, takenRel);
    fs.copyFileSync(path.join(HOST_MUSIC_DIR, "alpha01.flac"), srcPath);
    // 目标文件先占位（内容无关，只要在磁盘上存在）
    fs.copyFileSync(path.join(HOST_MUSIC_DIR, "alpha01.flac"), takenPath);

    const lib = await writeApi<{ id: number }>(api, "/api/libraries", "POST", {
      name: `e2e-orgexists-${stamp}`,
      base_dir: MUSIC_DIR,
    });
    let track: TrackRow | undefined;
    try {
      const scan = await writeApi<{ job_id?: number }>(api, "/api/scan", "POST", { library_id: lib.id });
      await expect
        .poll(async () => (await api.job(scan.job_id!)).status, { timeout: 60_000, intervals: [300, 600, 1000] })
        .toBe("done");
      const list = await api.get<{ items: TrackRow[] }>(`/api/tracks?library_id=${lib.id}&limit=50`);
      track = list.items.find((t) => t.rel_path === srcRel);
      expect(track, `扫描应收录 ${srcRel}`).toBeTruthy();

      // 标题改成「已被占用」的那个名字 ⇒ 目标 = takenRel ≠ 当前 srcRel
      const takenStem = takenRel.replace(/\.flac$/, "");
      await patchFullTags(api, track!, takenStem);

      const template = `{title}.flac`;
      const plan = await writeApi<Plan>(api, "/api/organize/plan", "POST", { template });
      const row = plan.rows.find((r) => r.track_id === track!.id);
      expect(row, `预演里应有 ${srcRel} 这一行`).toBeTruthy();
      expect(row!.old_rel).toBe(srcRel);
      expect(row!.new_rel, "目标应是被占用的那个文件").toBe(takenRel);
      expect(row!.status, `目标 ${takenRel} 已存在且不等于当前路径，应判冲突`).toBe("skip-exists");

      const trackId = track!.id;
      await page.addInitScript((id) => localStorage.setItem("mt.library", String(id)), lib.id);
      await page.goto("/organize");
      await tid(page, "app-shell").waitFor({ state: "visible" });
      await tid(page, "org-template").fill(template);
      await expect(tid(page, `org-preview-row-${trackId}`)).toBeVisible();
      await expect(tid(page, `org-preview-status-${trackId}`)).toHaveText("冲突");
      await expect(tid(page, "org-strategy")).toHaveValue("skip");
      await expectUiCountsMatchPlan(api, page, template);
    } finally {
      await dropLibrary(api, lib.id);
      for (const p of [srcPath, takenPath]) if (fs.existsSync(p)) fs.rmSync(p, { force: true });
    }
  });

  test("[OL-19:conflict-skip] 应用后目标路径改变，反向恢复原位", async ({ page, api }) => {
    // 所有测试库共享同一个 MUSIC_DIR；若用 alpha01.flac 这类公共文件，
    // 别的库的同名 track 会先被移动、抢走源文件。这里复制一份**唯一文件名**，
    // 保证只有本用例的 track 引用它（MUSIC_DIR 是 disposable 副本）。
    const unique = `e2e-org-unique-${Date.now()}.flac`;
    const uniquePath = path.join(HOST_MUSIC_DIR, unique);
    fs.copyFileSync(path.join(HOST_MUSIC_DIR, "alpha01.flac"), uniquePath);

    const lib = await writeApi<{ id: number }>(api, "/api/libraries", "POST", {
      name: `e2e-org-${Date.now()}`,
      base_dir: MUSIC_DIR,
    });
    let track: TrackRow | undefined;
    const originalRel = unique;
    let reversed = false;
    try {
      const scan = await writeApi<{ job_id?: number }>(api, "/api/scan", "POST", { library_id: lib.id });
      await expect
        .poll(async () => (await api.job(scan.job_id!)).status, { timeout: 60_000, intervals: [300, 600, 1000] })
        .toBe("done");
      const list = await api.get<{ items: TrackRow[] }>(`/api/tracks?library_id=${lib.id}&limit=50`);
      track = list.items.find((t) => t.rel_path === unique);
      expect(track, `扫描应收录唯一文件 ${unique}`).toBeTruthy();
      await patchFullTags(api, track!, "E2E Unique");

      const template = `e2e-org-${lib.id}/{title}`;
      await page.addInitScript((id) => localStorage.setItem("mt.library", String(id)), lib.id);
      await page.goto("/organize");
      await tid(page, "org-template").fill(template);
      await expect(tid(page, "org-apply")).toBeEnabled({ timeout: 20_000 });
      await tid(page, "org-apply").click();
      await expect(tid(page, "org-msg")).toBeVisible();
      await expect
        .poll(async () => (await api.get<{ track: TrackRow }>(`/api/tracks/${track!.id}`)).track.rel_path)
        .not.toBe(originalRel);

      await tid(page, "org-reverse").click();
      await expect
        .poll(async () => (await api.get<{ track: TrackRow }>(`/api/tracks/${track!.id}`)).track.rel_path)
        .toBe(originalRel);
      reversed = true;
    } finally {
      if (!reversed) {
        await writeApi<unknown>(api, "/api/organize/reverse", "POST").catch(() => undefined);
      }
      await dropLibrary(api, lib.id);
      // 反向清单可能把文件挪回别处；确保唯一副本不残留
      if (fs.existsSync(uniquePath)) fs.rmSync(uniquePath, { force: true });
      else if (track) {
        const now = await api.get<{ track: TrackRow }>(`/api/tracks/${track.id}`).catch(() => null);
        if (now?.track.rel_path) fs.rmSync(path.join(HOST_MUSIC_DIR, now.track.rel_path), { force: true });
      }
    }
  });
});

/**
 * #498 验收 3 · 历史版本的「写入来源」要按真实动作标注。
 *
 * 曾经 `/history` 只有一个 `default: 手动编辑` 兜底，于是匹配写入、复核接受、
 * 编码修复、手工改字段在历史里长得一模一样。这条用例走**真实界面**：
 * 曲目页「手动编辑字段」→ 改标题 → 保存更改，然后断言
 *   ① 后端落库的 `decision.origin` 是 null（手工改字段，不是任何一种自动来源）；
 *   ② 历史页该版本徽标显示「手动编辑」。
 *
 * 反例：把 `TrackPage.save()` 的 `origin` 写成 `"match"`，①② 都红。
 */
test.describe("Iter 3 历史来源 [#498]", () => {
  test("[OL-15:version-origin-manual] 手动编辑字段保存后，历史标「手动编辑」而不是某个自动来源", async ({ page, api }) => {
    const { lib, track } = await createScannedLibrary(api);
    try {
      await page.addInitScript((id) => localStorage.setItem("mt.library", String(id)), lib.id);
      await page.goto(`/track/${track.id}`);
      await tid(page, "app-shell").waitFor({ state: "visible" });

      // 展开「手动编辑字段」，改一个字段后保存（= 用户手工改字段）
      await tid(page, "track-edit-toggle").click();
      const titleInput = tid(page, "track-field-title");
      await expect(titleInput).toBeVisible();
      await titleInput.fill("E2E Origin Manual");
      await tid(page, "track-save").click();
      await expect(tid(page, "track-msg")).toBeVisible();

      // ① 后端口径：手工改字段不传来源
      const versions = await api.get<{
        items: { id: number; tags: Record<string, unknown>; decision?: { origin?: string | null } | null }[];
      }>(`/api/tracks/${track.id}/versions`);
      const manual = versions.items[0];
      expect(manual.tags.title, "版本应记下刚才手工填的标题").toBe("E2E Origin Manual");
      expect(
        manual.decision?.origin ?? null,
        "手工改字段不得被标成任何自动来源（match / review / encoding …）",
      ).toBeNull();

      // ② 界面口径：历史页徽标说「手动编辑」
      await page.goto(`/history?track=${track.id}`);
      await tid(page, "app-shell").waitFor({ state: "visible" });
      const row = tid(page, `history-version-${manual.id}`);
      await expect(row).toBeVisible();
      await expect(row, "手工改字段的版本应显示「手动编辑」").toContainText("手动编辑");
    } finally {
      await dropLibrary(api, lib.id);
    }
  });
});
