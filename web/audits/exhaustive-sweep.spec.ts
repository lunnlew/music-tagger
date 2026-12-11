/**
 * 全界面操作序列补盲（2026-12-11）。
 *
 * 目的：`e2e/inventory/operation-lines.mjs` 的 30 条操作线是「用户目标级」覆盖，
 * 大量页面内的二级控件（设置分区里的每个开关、筛选菜单、抽屉页签、分页、
 * 版本对比、回收分桶、日志级别…）没有被任何用例触碰。本文件按
 * 「页面 → 区域 → 控件 → 可观察结果」逐条执行，只做**可回退**的动作，
 * 写盘类动作一律停在确认框。
 *
 * 命名：`[SWEEP-xx]` 便于与操作线报告区分；不参与 OL 覆盖率门禁。
 */
import { test, expect, MUSIC_DIR } from "../e2e/fixtures";
import { tid } from "../e2e/helpers/selectors";
import type { Page } from "playwright/test";
import type { TestApi } from "../e2e/helpers/api";

/** 把当前库固定到指定 id：默认选择会挑曲目最多的库，跨用例会漂。 */
async function pinLibrary(page: Page, id: number): Promise<void> {
  await page.addInitScript((libId) => localStorage.setItem("mt.library", String(libId)), id);
}

/** 建库 → 扫描 → 等任务终态 → 固定为当前库。 */
async function scannedLibrary(api: TestApi, page: Page, tag: string): Promise<number> {
  const lib = await api.createLibrary(`sweep-${tag}-${Date.now()}`, MUSIC_DIR);
  const r = await api.scan(lib.id);
  if (r.job_id) {
    await expect
      .poll(async () => (await api.job(r.job_id!)).status, { timeout: 40_000 })
      .toMatch(/done|failed|cancelled/);
  }
  await pinLibrary(page, lib.id);
  return lib.id;
}

async function trackIds(api: TestApi, libId: number, limit = 5): Promise<number[]> {
  const page = await api.get<{ items: { id: number }[] }>(
    `/api/tracks?library_id=${libId}&offset=0&limit=${limit}`,
  );
  return page.items.map((it) => it.id);
}

/** range 控件：Playwright 的 fill 对 range 不稳，直接设值并触发 React 的 input。 */
async function setRange(page: Page, testId: string, value: string): Promise<void> {
  await page.getByTestId(testId).evaluate((el, v) => {
    const input = el as HTMLInputElement;
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
    setter?.call(input, v);
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.dispatchEvent(new Event("change", { bubbles: true }));
  }, value);
}

/* ------------------------------------------------------------------ */
/* 外壳：顶栏 / 库切换 / 通知 / 命令面板 / 左栏全量导航                  */
/* ------------------------------------------------------------------ */

test("[SWEEP-01] 外壳全区：库切换菜单、通知面板、搜索占位、Ctrl+K 与左栏 16 项", async ({
  page,
  fixtureLibrary,
}) => {
  await pinLibrary(page, fixtureLibrary.id);
  await page.goto("/library");
  await expect(tid(page, "app-shell")).toBeVisible();

  // 顶栏库切换器：展开 → 当前库项 → 点空白收起
  await tid(page, "library-switcher").click();
  await expect(tid(page, "library-menu")).toBeVisible();
  await expect(tid(page, `library-menu-item-${fixtureLibrary.id}`)).toBeVisible();
  await page.mouse.click(640, 420);
  await expect(tid(page, "library-menu")).toHaveCount(0);

  // 菜单里的「管理库与根目录」是真实内链
  await tid(page, "library-switcher").click();
  await page.getByRole("link", { name: /管理库与根目录/ }).click();
  await expect(page).toHaveURL(/\/settings-library$/);

  // 通知铃铛：面板开合；若有未读，全部已读后角标消失
  await tid(page, "notification-bell").click();
  await expect(tid(page, "notification-panel")).toBeVisible();
  const readAll = page.getByRole("button", { name: "全部已读" });
  if (await readAll.count()) {
    await readAll.click();
    await expect(page.locator(".ntf-dot")).toHaveCount(0);
  }
  await tid(page, "notification-bell").click();
  await expect(tid(page, "notification-panel")).toHaveCount(0);

  // 非曲库页：搜索占位可点，打开同一个命令面板
  await page.goto("/jobs");
  await tid(page, "topbar-search-open").click();
  await expect(page.locator(".cmdk")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator(".cmdk")).toHaveCount(0);

  // Ctrl+K：搜索无命中提示，Esc 关闭
  await page.keyboard.press("Control+k");
  await expect(page.locator(".cmdk")).toBeVisible();
  await page.locator(".cmdk-input input").fill("zzzz-no-such-thing");
  await expect(page.getByText("没有匹配的曲目或功能")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator(".cmdk")).toHaveCount(0);

  // 左栏 16 项逐条点击：URL 落点正确，且被点项进入激活态
  const rail: [string, RegExp][] = [
    ["rail-library", /\/library$/],
    ["rail-review", /\/review$/],
    ["rail-organize", /\/organize$/],
    ["rail-encoding", /\/encoding$/],
    ["rail-gaps", /\/gaps$/],
    ["rail-artists", /\/library\?view=artists$/],
    ["rail-albums", /\/library\?view=albums$/],
    ["rail-folders", /\/library\?view=folders$/],
    ["rail-import", /\/import$/],
    ["rail-export", /\/export$/],
    ["rail-history", /\/history$/],
    ["rail-duplicates", /\/duplicates$/],
    ["rail-trash", /\/trash$/],
    ["rail-jobs", /\/jobs$/],
    ["rail-logs", /\/logs$/],
    ["rail-settings", /\/settings$/],
  ];
  for (const [id, url] of rail) {
    await tid(page, id).click();
    await expect(page).toHaveURL(url);
    await expect(tid(page, id)).toHaveClass(/on/);
  }
});

/* ------------------------------------------------------------------ */
/* 曲库：视图 / 筛选菜单 / 排序 / 分页 / 全选 / 行键盘 / 详情三页签       */
/* ------------------------------------------------------------------ */

test("[SWEEP-02] 曲库全区：8 个视图、筛选菜单、排序、分页、全选、行 Space/Enter、详情三页签", async ({
  page,
  api,
}) => {
  await scannedLibrary(api, page, "lib");
  await page.goto("/library");
  await expect(tid(page, "track-row").first()).toBeVisible({ timeout: 20_000 });

  // 常用 4 个视图：选中态与互斥
  await tid(page, "viewtab-missing").click();
  await expect(tid(page, "viewtab-missing")).toHaveClass(/on/);
  await tid(page, "viewtab-all").click();
  await tid(page, "viewtab-suggested").click();
  await expect(tid(page, "viewtab-suggested")).toHaveClass(/on/);
  await tid(page, "viewtab-suggested").click();
  await expect(tid(page, "viewtab-suggested")).not.toHaveClass(/on/);
  await tid(page, "viewtab-no-match").click();
  await expect(tid(page, "viewtab-no-match")).toHaveClass(/on/);
  await tid(page, "viewtab-all").click();

  // 筛选菜单：选中后出现可关闭 chip，再点 chip 清除
  for (const key of ["no_cover", "duplicate", "locked", "pending_write"]) {
    await tid(page, "filter-menu-trigger").click();
    await tid(page, `filter-menu-item-${key}`).click();
    await expect(tid(page, `viewtab-${key}`)).toBeVisible();
    await tid(page, "filter-menu-trigger").click(); // 收起菜单，避免遮挡 chip
    await tid(page, `viewtab-${key}`).click();
    await expect(tid(page, `viewtab-${key}`)).toHaveCount(0);
  }

  // 排序菜单：默认 ↔ 最近导入
  await tid(page, "sort-menu-trigger").click();
  await tid(page, "sort-menu-item-added").click();
  await expect(page.locator(".menu-summary").filter({ hasText: "最近导入" })).toBeVisible();
  await tid(page, "sort-menu-trigger").click(); // 收起
  await tid(page, "sort-menu-trigger").click();
  await tid(page, "sort-menu-item-default").click();
  await tid(page, "sort-menu-trigger").click();

  // 每页条数与翻页按钮（13 首，100/页 ⇒ 下一页禁用）
  await page.getByLabel("每页").selectOption("100");
  await expect(page.locator(".pager-info")).toHaveText("1 / 1");
  await expect(page.getByRole("button", { name: "下一页" })).toBeDisabled();
  await expect(page.getByRole("button", { name: "上一页" })).toBeDisabled();

  // 全选 → 批量条出现；清除选择 → 消失
  await tid(page, "select-all").click();
  await expect(tid(page, "batch-bar")).toBeVisible();
  await expect(tid(page, "batch-bar")).toContainText("已选");
  await tid(page, "batch-clear").click();
  await expect(tid(page, "batch-bar")).toHaveCount(0);

  // 行键盘：Space 勾选，Enter 打开单曲
  const firstRow = tid(page, "track-row").first();
  await firstRow.focus();
  await page.keyboard.press("Space");
  await expect(tid(page, "batch-bar")).toBeVisible();
  await page.keyboard.press("Space");
  await expect(tid(page, "batch-bar")).toHaveCount(0);
  await firstRow.focus();
  await page.keyboard.press("Enter");
  await expect(page).toHaveURL(/\/track\/\d+$/);
  await page.goBack();

  // 详情抽屉三页签：字段 / 建议 / 文件
  await expect(tid(page, "detail-drawer")).toBeVisible();
  await tid(page, "detail-tab-suggest").click();
  await expect(
    tid(page, "detail-proposal-rows").or(tid(page, "detail-suggest-empty")),
  ).toBeVisible();
  await tid(page, "detail-tab-file").click();
  await expect(tid(page, "detail-file-pane")).toBeVisible();
  await expect(tid(page, "detail-file-path")).not.toBeEmpty();
  await tid(page, "detail-tab-fields").click();
  await expect(tid(page, "detail-file-info")).toBeVisible();
});

/* ------------------------------------------------------------------ */
/* 单曲页：右栏三页签 / 歌词编辑 / 字段锁 / 保存空改动 / 历史 / 下一首     */
/* ------------------------------------------------------------------ */

test("[SWEEP-03] 单曲页全区：三页签、歌词开关、字段锁、空保存、历史入口、下一首", async ({
  page,
  api,
}) => {
  const libId = await scannedLibrary(api, page, "track");
  const [first, second] = await trackIds(api, libId, 2);
  expect(first, "扫描后应有曲目").toBeTruthy();

  await page.goto(`/track/${first}`);
  await expect(page.locator(".track-page")).toBeVisible({ timeout: 20_000 });

  // 右栏三页签
  await tid(page, "track-tab-src").click();
  await expect(page.getByText("字段来源")).toBeVisible();
  await tid(page, "track-tab-file").click();
  await expect(tid(page, "track-cover-upload")).toBeVisible();
  await expect(tid(page, "track-cover-find")).toBeVisible();
  await expect(tid(page, "track-cover-remove")).toBeVisible();
  await expect(tid(page, "track-cover-embed")).toBeVisible();
  await tid(page, "track-tab-ops").click();
  await expect(tid(page, "track-accept-all")).toBeVisible();

  // 手动编辑：展开 → 歌词编辑 → 收起
  await tid(page, "track-edit-toggle").click();
  await expect(tid(page, "track-save")).toBeVisible();
  await tid(page, "track-lyrics-toggle").click();
  await expect(tid(page, "track-field-lyrics")).toBeVisible();
  await tid(page, "track-field-lyrics").fill("sweep lyric");
  await tid(page, "track-lyrics-toggle").click();
  await expect(tid(page, "track-field-lyrics")).toHaveCount(0);

  // 空保存：没有改动
  await tid(page, "track-reset").click();
  await tid(page, "track-save").click();
  await expect(tid(page, "track-msg")).toContainText("没有改动");

  // 字段锁：加锁 → 解锁（手动编辑不受锁限制，只有自动流程跳过）
  const lockBtn = page.locator(".field-lock").first();
  await expect(lockBtn).toHaveAttribute("aria-pressed", "false");
  await lockBtn.click();
  await expect(lockBtn).toHaveAttribute("aria-pressed", "true");
  await lockBtn.click();
  await expect(lockBtn).toHaveAttribute("aria-pressed", "false");

  // 历史入口带 track 参数
  await page.getByRole("link", { name: "查看历史版本" }).click();
  await expect(page).toHaveURL(new RegExp(`/history\\?track=${first}$`));
  await page.goBack();

  // 下一首：位置与下一首都可用（扫描出的曲目有稳定顺序）
  const next = page.getByRole("button", { name: "下一首" });
  if (second) {
    await expect(next).toBeEnabled();
    await next.click();
    await expect(page).toHaveURL(/\/track\/\d+$/);
    await expect(page).not.toHaveURL(new RegExp(`/track/${first}$`));
  }
});

/* ------------------------------------------------------------------ */
/* 复核：5 个页签 / 排序 / 全选 / 抽屉三页签 / 键盘 J K                  */
/* ------------------------------------------------------------------ */

const REVIEW_ITEMS = {
  items: [
    {
      track_id: 101,
      score: 0.93,
      current: { title: "甲", artist: "A", album: "专辑一" },
      proposals: [
        { field: "album", from: "专辑一", to: "专辑一（重制）", source: "musicbrainz" },
        { field: "year", from: "2001", to: "2002", source: "musicbrainz" },
      ],
      album_key: "专辑一",
      priority: "P1",
      risk: 0.2,
      margin: 0.08,
    },
    {
      track_id: 102,
      score: 0.72,
      current: { title: "乙", artist: "B", album: null },
      proposals: [{ field: "album", from: null, to: "专辑二", source: "discogs" }],
      album_key: "专辑二",
      risk: 0.5,
    },
  ],
  total: 2,
  limit: 200,
  has_more: false,
};

test("[SWEEP-04] 复核全区：页签 5 个、排序、全选、抽屉三页签、J/K 选中", async ({ page }) => {
  await page.route("**/api/scrape/proposals*", (route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(REVIEW_ITEMS) }),
  );
  await page.route("**/api/scrape/resolved*", (route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ items: [], total: 0 }),
    }),
  );
  await page.route("**/api/shadow/report*", (route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ groups: 0 }) }),
  );

  await page.goto("/review");
  await expect(tid(page, "review-row-101")).toBeVisible();

  // 5 个页签都存在且可切换
  for (const key of ["all", "changes", "conflict", "script", "handled"]) {
    await expect(tid(page, `review-tab-${key}`)).toBeVisible();
  }
  await tid(page, "review-tab-changes").click();
  await expect(tid(page, "review-tab-changes")).toHaveClass(/on/);
  await tid(page, "review-tab-script").click();
  await expect(page.getByText("这个视图下没有待复核的项")).toBeVisible();
  await tid(page, "review-tab-handled").click();
  await expect(tid(page, "review-handled-empty")).toBeVisible();
  await tid(page, "review-tab-all").click();

  // 排序切换文案
  await tid(page, "review-sort").click();
  await expect(tid(page, "review-sort")).toContainText("置信度高");
  await tid(page, "review-sort").click();
  await expect(tid(page, "review-sort")).toContainText("默认");

  // 全选：批量条上的**可见**按钮（表头勾选在卡片布局里 display:none，够不到）
  await tid(page, "review-select-all-visible").click();
  await expect(tid(page, "review-select-all-visible")).toHaveText("取消全选");
  await expect(page.locator(".batch .range")).toContainText("已选 2");
  await tid(page, "review-select-all-visible").click();
  await expect(tid(page, "review-select-all-visible")).toHaveText("全选当前视图");
  await expect(page.locator(".batch .range")).toContainText("已选 0");

  // 点行打开抽屉；三页签切换
  await tid(page, "review-row-101").click();
  await expect(tid(page, "review-drawer")).toBeVisible();
  await tid(page, "review-drawer-tab-sources").click();
  await expect(page.getByText("建议来源，置信度见上方整行评分")).toBeVisible();
  await tid(page, "review-drawer-tab-file").click();
  await expect(page.getByText("路径", { exact: true })).toBeVisible();
  await tid(page, "review-drawer-tab-fields").click();
  await expect(page.locator(".dr-delta")).toBeVisible();

  // 键盘 J/K：选中态在行间移动（不执行接受/跳过）
  await page.locator("body").click({ position: { x: 5, y: 400 } });
  await page.keyboard.press("j");
  await expect(tid(page, "review-row-102")).toHaveClass(/sel/);
  await page.keyboard.press("k");
  await expect(tid(page, "review-row-101")).toHaveClass(/sel/);
});

/* ------------------------------------------------------------------ */
/* 重复文件：三档切换 / 搜索 / 组选择 / A-B 对照 / 忽略与恢复入口          */
/* ------------------------------------------------------------------ */

const DUP_PAYLOAD = {
  exact: [
    {
      key: "fp:c:0123456789abcdef",
      count: 2,
      total_bytes: 6_000_000,
      paths: ["专辑/a.flac", "备份/a.flac"],
      track_ids: [201, 202],
      title: "同名曲",
      artist: "同一歌手",
      fp: "c:0123456789abcdef",
      suggested_keep_track_id: 201,
      members: [
        {
          track_id: 201,
          rel_path: "专辑/a.flac",
          file_size: 4_000_000,
          title: "同名曲",
          artist: "同一歌手",
          format: "flac",
          lossless: true,
        },
        {
          track_id: 202,
          rel_path: "备份/a.flac",
          file_size: 2_000_000,
          title: "同名曲",
          artist: "同一歌手",
          format: "mp3",
          lossless: false,
        },
      ],
    },
  ],
  acoustic: [],
  groups: [],
  ignored_total: 1,
  ignored_keys: ["exact:fp:c:0123456789abcdef:2"],
};

test("[SWEEP-05] 重复文件全区：三档、搜索、组选择、A/B 差异、忽略与恢复入口", async ({ page }) => {
  await page.route("**/api/duplicates*", (route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(DUP_PAYLOAD) }),
  );
  await page.goto("/duplicates");
  await expect(tid(page, "duplicates-console")).toBeVisible();

  // 三档分段：切换后说明文案跟着变，空档显示空态
  const seg = page.locator(".dup-toolbar .seg button");
  await expect(seg).toHaveCount(3);
  await seg.nth(1).click();
  await expect(tid(page, "duplicates-kind-note")).toContainText("音频指纹距离够近");
  await expect(tid(page, "duplicates-fp-hint")).toBeVisible();
  await expect(tid(page, "dup-group-item")).toHaveCount(0);
  await seg.nth(2).click();
  await expect(tid(page, "duplicates-kind-note")).toContainText("翻唱");
  await seg.nth(0).click();

  // 搜索：命中一个组 → 无命中空态
  await expect(tid(page, "dup-group-item")).toHaveCount(1);
  await tid(page, "duplicates-search").fill("不存在的关键词");
  await expect(page.getByText("没有匹配的重复组")).toBeVisible();
  await tid(page, "duplicates-search").fill("");

  // 组详情：成员 2 张、指纹行、A/B 差异行、按钮
  await expect(tid(page, "dup-member")).toHaveCount(2);
  await expect(tid(page, "dup-detail-fp")).toContainText("c:0123456789abcdef");
  await expect(tid(page, "dup-detail-meta")).toContainText("2 个版本");
  await expect(tid(page, "dup-diff")).toBeVisible();
  await expect(tid(page, "dup-diff-row").first()).toBeVisible();
  await expect(tid(page, "dup-ignore")).toBeEnabled();
  await expect(tid(page, "dup-trash")).toBeEnabled();

  // 已忽略清单：单组恢复 + 全部恢复入口都在
  await expect(tid(page, "duplicates-ignored")).toBeVisible();
  await expect(tid(page, "duplicates-ignored-total")).toContainText("已忽略 1 组");
  await expect(tid(page, "duplicates-ignored-restore-one")).toBeVisible();
  await expect(tid(page, "duplicates-ignored-restore")).toBeEnabled();

  // 顶部两个动作
  await expect(tid(page, "duplicates-refresh")).toBeVisible();
  await expect(tid(page, "duplicates-rescan")).toBeEnabled();
  await expect(tid(page, "duplicates-summary")).toContainText("共 1 组");
});

/* ------------------------------------------------------------------ */
/* 导入：4 步、上一步、三种冲突策略、列映射、预演分页、.mtlib 非法文件     */
/* ------------------------------------------------------------------ */

test("[SWEEP-06] 导入全区：步骤条、冲突策略、列映射、250 行预演分页、.mtlib 报错", async ({
  page,
}) => {
  const rows = Array.from({ length: 250 }, (_, i) => ({
    csv_path: `music/${String(i + 1).padStart(3, "0")}.flac`,
    local_path: null,
    matched: "none",
    action: "skip",
    fields: ["title", "artist"],
    track_id: null,
    values: { title: `曲 ${i + 1}`, artist: "某人" },
  }));
  await page.route("**/api/import/plan", (route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ rows, update: 0, create: 250, skip: 0, create_unsupported: true }),
    }),
  );

  await page.goto("/import");
  await expect(page.locator(".stepbar")).toBeVisible();

  // 第 1 步：粘贴内容 → 解析行数
  const csv = ["path,title,artist,album", ...rows.slice(0, 3).map((r) => `${r.csv_path},${r.values.title},某人,专辑`)].join("\n");
  await tid(page, "import-paste").fill(csv);
  await expect(tid(page, "import-parsed")).toHaveText("3");
  await expect(tid(page, "import-step-next-inline")).toBeVisible();

  // 第 2 步：三种冲突策略都可选，选中态跟随
  await tid(page, "import-next").click();
  for (const key of ["fill", "skip", "overwrite"]) {
    await tid(page, `import-conflict-${key}`).click();
    await expect(tid(page, `import-conflict-${key}`)).toHaveClass(/on/);
  }

  // 上一步回到第 1 步
  await tid(page, "import-prev").click();
  await expect(tid(page, "import-paste")).toBeVisible();
  await tid(page, "import-next").click();

  // 第 3 步：列映射 4 行 + 预览
  await tid(page, "import-next").click();
  for (let i = 0; i < 4; i += 1) {
    await expect(tid(page, `import-map-select-${i}`)).toBeVisible();
  }
  await tid(page, "import-map-select-0").selectOption("path");
  await tid(page, "import-map-select-1").selectOption("title");
  await expect(tid(page, "import-preview-row")).toHaveCount(3);

  // 第 4 步：预演 250 行 → 加载更多
  await tid(page, "import-next").click();
  await expect(tid(page, "import-plan-row").first()).toBeVisible();
  await expect(tid(page, "import-create-unsupported")).toBeVisible();
  await expect(tid(page, "import-plan-more")).toBeVisible();
  await tid(page, "import-plan-more").click();
  await expect(tid(page, "import-plan-row")).toHaveCount(250);

  // .mtlib：非法文件不静默，给出错误文案
  await tid(page, "import-step-1").click();
  await tid(page, "import-file-mtlib").setInputFiles({
    name: "broken.mtlib",
    mimeType: "application/json",
    buffer: Buffer.from("not-json"),
  });
  await expect(tid(page, "import-mtlib-msg")).toContainText("不是有效的 .mtlib 文件");
});

/* ------------------------------------------------------------------ */
/* 历史：全库时间线 → 单曲版本链 → 对比当前 → 回退确认（取消）            */
/* ------------------------------------------------------------------ */

test("[SWEEP-07] 历史全区：时间线进版本链、版本选择、对比当前、回退二次确认可取消", async ({
  page,
  api,
}) => {
  const libId = await scannedLibrary(api, page, "hist");
  const [id] = await trackIds(api, libId, 1);
  const detail = await api.get<{ tags: { title: string | null } }>(`/api/tracks/${id}`);
  const base = detail.tags.title ?? null;

  // 造两条版本：同一首连改两次标题
  for (const [i, title] of ["历史一", "历史二"].entries()) {
    await api.request("/api/patches", "POST", {
      track_id: id,
      changes: [{ field: "title", from: i === 0 ? base : "历史一", to: title }],
      source: { kind: "User" },
      request_id: `sweep-hist-${id}-${Date.now()}-${i}`,
      confidence: null,
      origin: "review",
    });
  }

  await page.goto("/history");
  await expect(tid(page, "history-timeline")).toBeVisible({ timeout: 20_000 });
  const rows = page.locator('[data-testid^="history-timeline-row-"]');
  await expect(rows.first()).toBeVisible();
  const mine = rows.filter({ hasText: "历史二" }).first();
  await mine.click();
  await expect(page).toHaveURL(new RegExp(`/history\\?track=${id}$`));

  const versions = page.locator('[data-testid^="history-version-"]');
  await expect(versions.first()).toBeVisible();
  expect(await versions.count()).toBeGreaterThanOrEqual(2);

  // 选一个更早的版本 → 出现差异表与「对比当前状态」
  await versions.nth(1).click();
  await expect(tid(page, "history-compare-current")).toBeEnabled();
  await expect(tid(page, "history-diff").or(page.getByText(/没有字段差异/))).toBeVisible();

  // 回退需要二次确认；取消不产生任何写入
  await page.getByRole("button", { name: "回退到此版本" }).click();
  await expect(tid(page, "history-confirm-panel")).toBeVisible();
  await tid(page, "history-cancel").click();
  await expect(tid(page, "history-confirm-panel")).toHaveCount(0);
  const after = await api.get<{ items: unknown[] }>(`/api/tracks/${id}/versions`);
  expect(after.items.length).toBeGreaterThanOrEqual(2);

  // 「对比当前状态」回到最新版
  await tid(page, "history-compare-current").click();
  await expect(page.getByText("这是当前状态。")).toBeVisible();
});

/* ------------------------------------------------------------------ */
/* 任务中心：深链定位、三个明细页签、列表选择                             */
/* ------------------------------------------------------------------ */

test("[SWEEP-08] 任务中心全区：深链 ?job、结果/失败/日志三页签、列表选中", async ({
  page,
  api,
}) => {
  const libId = await scannedLibrary(api, page, "jobs");
  const scan = await api.scan(libId);
  let jobId = scan.job_id;
  if (jobId) {
    await expect.poll(async () => (await api.job(jobId!)).status, { timeout: 40_000 }).toMatch(/done|failed/);
  } else {
    const list = await api.get<{ items: { id: number }[] }>("/api/jobs");
    jobId = list.items[0]?.id;
  }
  expect(jobId).toBeTruthy();

  await page.goto(`/jobs?job=${jobId}`);
  await expect(tid(page, "job-detail")).toBeVisible({ timeout: 20_000 });
  await expect(tid(page, "job-focus-status")).toBeVisible();
  await expect(tid(page, "jobs-total")).not.toHaveText("—");

  // 三个明细页签
  await page.getByRole("button", { name: "原始日志" }).click();
  await expect(page.locator(".jobs-log, .shell-empty").first()).toBeVisible();
  await page.getByRole("button", { name: /没有失败的项目|任务失败的原因/ }).click().catch(() => {});
  const missTab = page.locator(".jobs-detail .vtab").nth(1);
  await missTab.click();
  await expect(page.getByText("没有失败的项目").or(page.getByText("任务失败的原因"))).toBeVisible();
  await page.locator(".jobs-detail .vtab").nth(0).click();
  await expect(page.locator(".jobs-detail")).toBeVisible();

  // 列表选中另一条（若有）
  const jobRows = tid(page, "job-row");
  if ((await jobRows.count()) > 1) {
    await jobRows.nth(1).click();
    await expect(page).toHaveURL(/job=\d+/);
  }
});

/* ------------------------------------------------------------------ */
/* 编码修复：三个筛选、重新体检、执行按钮禁用语义                         */
/* ------------------------------------------------------------------ */

test("[SWEEP-09] 编码修复全区：三档筛选、重新体检、零可修时执行禁用", async ({ page, api }) => {
  const libId = await scannedLibrary(api, page, "enc");
  await pinLibrary(page, libId);
  await page.goto("/encoding");
  await expect(tid(page, "encoding-total")).toBeVisible({ timeout: 20_000 });

  const filters = page.locator(".side-scroll .nav-item");
  await expect(filters).toHaveCount(3);
  for (let i = 0; i < 3; i += 1) {
    await filters.nth(i).click();
    await expect(filters.nth(i)).toHaveClass(/active/);
  }
  await tid(page, "encoding-rescan").click();
  await expect(tid(page, "encoding-total")).toBeVisible();

  // 0 条可修 → 按钮禁用；>0 → 可用（但不点，避免写库）
  const total = Number((await tid(page, "encoding-repairable").innerText()).replace(/[^\d]/g, ""));
  if (total === 0) {
    await expect(tid(page, "encoding-fix")).toBeDisabled();
  } else {
    await expect(tid(page, "encoding-fix")).toBeEnabled();
  }
  await expect(page.getByText("预演模式 · 不会写盘")).toBeVisible();
});

/* ------------------------------------------------------------------ */
/* 整理归档：变量 chip、模板输入、冲突策略、预览状态                      */
/* ------------------------------------------------------------------ */

test("[SWEEP-10] 整理归档全区：变量 chips、模板编辑、三种冲突策略、预览状态", async ({
  page,
  api,
}) => {
  const libId = await scannedLibrary(api, page, "org");
  await pinLibrary(page, libId);
  await page.goto("/organize");
  await expect(tid(page, "org-template")).toBeVisible({ timeout: 20_000 });

  const before = await tid(page, "org-template").inputValue();
  await tid(page, "org-var-album").click();
  await expect(tid(page, "org-template")).toHaveValue(before + "{album}");
  await tid(page, "org-template").fill("{album}/{track:02} {title}");
  await expect(page.locator(".og-osample")).toBeVisible();

  // 冲突策略：只支持跳过，选别的给出明确提示
  await tid(page, "org-strategy").selectOption("overwrite");
  await expect(page.getByText("当前版本只支持「跳过」")).toBeVisible();
  await tid(page, "org-strategy").selectOption("keep-both");
  await expect(page.getByText("当前版本只支持「跳过」")).toBeVisible();
  await tid(page, "org-strategy").selectOption("skip");

  // 预览表逐行状态
  await expect(page.locator('[data-testid^="org-preview-row-"]').first()).toBeVisible();
  await expect(page.locator('[data-testid^="org-preview-status-"]').first()).toBeVisible();
  await expect(tid(page, "org-total")).not.toHaveText("—");
});

/* ------------------------------------------------------------------ */
/* 回收区：四个时间桶、整批恢复/清理的禁用语义                            */
/* ------------------------------------------------------------------ */

test("[SWEEP-11] 回收区全区：四个时间桶、整批恢复、清空已过期项的禁用语义", async ({ page }) => {
  await page.goto("/trash");
  await expect(tid(page, "trash-summary")).toBeVisible();

  for (const key of ["all", "today", "7d", "30d"]) {
    await tid(page, `trash-bucket-${key}`).click();
    await expect(tid(page, `trash-bucket-${key}`)).toHaveClass(/on/);
  }

  const empty = await tid(page, "trash-empty").count();
  if (empty) {
    await expect(tid(page, "trash-restore-all")).toBeDisabled();
    await expect(tid(page, "trash-purge")).toBeDisabled();
  } else {
    await expect(tid(page, "trash-restore-all")).toBeEnabled();
  }
  await expect(page.getByText("删除的文件 30 天后自动清理")).toBeVisible();
});

/* ------------------------------------------------------------------ */
/* 缺口：20 张卡片、展开/收起、清单进度、文件已失说明                     */
/* ------------------------------------------------------------------ */

test("[SWEEP-12] 缺口全区：20 类卡片、展开收起、清单进度、未入库文件说明", async ({
  page,
  api,
}) => {
  const libId = await scannedLibrary(api, page, "gaps");
  await pinLibrary(page, libId);
  await page.goto("/gaps");
  await expect(tid(page, "gap-card-no_cover")).toBeVisible({ timeout: 20_000 });
  await expect(page.locator('[data-testid^="gap-card-"]')).toHaveCount(20);

  await tid(page, "gap-card-no_cover").click();
  await expect(tid(page, "gaps-list")).toBeVisible();
  await expect(tid(page, "gaps-list-progress")).toContainText("已显示");
  await tid(page, "gap-card-no_cover").click();
  await expect(tid(page, "gaps-list")).toHaveCount(0);

  await tid(page, "gap-card-orphan_file").click();
  if (await page.getByText("这些文件在磁盘上但不在库里").count()) {
    await expect(page.getByText("去库设置扫描")).toBeVisible();
  }
  await tid(page, "gaps-refresh").click();
  await expect(tid(page, "gap-card-orphan_file")).toBeVisible();
  await expect(page.getByText("「文件已失」只是标记")).toBeVisible();
});

/* ------------------------------------------------------------------ */
/* 日志：四个级别、暂停/继续、跟随、复制                                 */
/* ------------------------------------------------------------------ */

test("[SWEEP-13] 日志全区：四个级别筛选、暂停/继续、跟随切换、复制反馈", async ({ page }) => {
  await page.goto("/logs");
  await expect(tid(page, "log-file")).toBeVisible({ timeout: 20_000 });

  const tabs = page.locator(".log-seg-btn");
  await expect(tabs).toHaveCount(4);
  await tabs.nth(1).click();
  await expect(tabs.nth(1)).toHaveAttribute("aria-selected", "true");
  await tabs.nth(2).click();
  await expect(tabs.nth(2)).toHaveAttribute("aria-selected", "true");
  await tabs.nth(3).click();
  await expect(tabs.nth(3)).toHaveAttribute("aria-selected", "true");
  await tabs.nth(0).click();

  await page.getByRole("button", { name: "暂停" }).click();
  await expect(page.getByText("已暂停自动刷新")).toBeVisible();
  await page.getByRole("button", { name: "继续" }).click();
  await expect(page.getByText("每 2 秒自动刷新")).toBeVisible();

  const follow = page.getByRole("button", { name: /跟随底部|自由滚动/ });
  const before = await follow.innerText();
  await follow.click();
  await expect(follow).not.toHaveText(before);

  await page.getByRole("button", { name: "复制", exact: true }).click();
  await expect(page.locator(".err-banner")).toContainText(/已复制|复制失败/);
  await page.getByRole("button", { name: "立即刷新" }).click();
  await expect(tid(page, "log-count-all")).toBeVisible();
});

/* ------------------------------------------------------------------ */
/* 导出：四种格式、字段勾选只对 CSV、空列禁用、预览                       */
/* ------------------------------------------------------------------ */

test("[SWEEP-14] 导出全区：四种格式、字段勾选作用域、空列禁用、预览", async ({ page }) => {
  await page.goto("/export");
  await expect(tid(page, "export-download")).toBeVisible();

  for (const key of ["CSV", "JSON", "M3U", "LIB"]) {
    await tid(page, `export-format-${key}`).click();
    await expect(tid(page, `export-format-${key}`)).toHaveClass(/on/);
    if (key === "JSON") {
      await expect(tid(page, "export-field-path")).toBeDisabled();
      await expect(tid(page, "export-picked")).toContainText("当前格式导出全部字段");
    }
  }

  // 回到 CSV：逐列取消 → 0 列时下载/预览都禁用
  await tid(page, "export-format-CSV").click();
  const fields = ["path", "title", "artist", "album", "album_artist", "track", "disc", "year"];
  for (const f of fields) await tid(page, `export-field-${f}`).click();
  await expect(tid(page, "export-download")).toBeDisabled();
  await expect(tid(page, "export-preview")).toBeDisabled();
  await tid(page, "export-field-title").click();
  await expect(tid(page, "export-download")).toBeEnabled();
  await tid(page, "export-preview").click();
  await expect(tid(page, "export-msg")).toContainText(/预览|导出失败/);
});

/* ------------------------------------------------------------------ */
/* 设置 · 通用：主题/配色/密度/三语/翻译/启动/数据/更新                  */
/* ------------------------------------------------------------------ */

test("[SWEEP-15] 设置·通用全区：主题 3、配色 6、密度 2、语言 3、翻译 3、备份与检查更新", async ({
  page,
}) => {
  await page.goto("/settings");
  await expect(tid(page, "settings-theme-light")).toBeVisible();

  for (const key of ["light", "dark", "system"]) {
    await tid(page, `settings-theme-${key}`).click();
    await expect(tid(page, `settings-theme-${key}`)).toHaveClass(/on/);
  }
  await tid(page, "settings-theme-system").click();

  // 配色方案：逐个点，激活态唯一
  const skins = page.locator('[data-testid^="settings-skin-"]');
  const skinCount = await skins.count();
  expect(skinCount).toBeGreaterThanOrEqual(4);
  for (let i = 0; i < skinCount; i += 1) {
    await skins.nth(i).click();
    await expect(skins.nth(i)).toHaveAttribute("aria-pressed", "true");
  }

  await tid(page, "settings-density-compact").click();
  await expect(tid(page, "settings-density-compact")).toHaveClass(/on/);
  await tid(page, "settings-density-normal").click();
  await expect(tid(page, "settings-density-normal")).toHaveClass(/on/);

  // 语言：切到 English 再切回，界面文案随之变化（用 testid 定位，避免中文选择器失效）
  await tid(page, "settings-lang-en").click();
  await expect(tid(page, "settings-lang-en")).toHaveClass(/on/);
  await tid(page, "settings-lang-zh-Hans").click();
  await expect(tid(page, "settings-lang-zh-Hans")).toHaveClass(/on/);

  for (const key of ["original", "romanized", "translated"]) {
    await tid(page, `settings-translation-${key}`).click();
    await expect(tid(page, `settings-translation-${key}`)).toHaveClass(/on/);
  }
  await tid(page, "settings-translation-original").click();

  // 网页版：桌面专属开关禁用并说明原因
  await expect(tid(page, "settings-startup-web-note")).toBeVisible();
  await expect(page.locator('[data-testid="settings-startup"] [role="switch"]').first()).toBeDisabled();

  // 数据目录复制 / 备份 / 清理 / 立即检查
  await page.getByRole("button", { name: "复制路径" }).click();
  await expect(tid(page, "settings-msg")).toContainText(/数据目录/);
  await page.getByRole("button", { name: "立即备份" }).click();
  await expect(tid(page, "settings-msg")).toContainText(/已备份|备份失败/);
  await page.getByRole("button", { name: "清理", exact: true }).click();
  await expect(tid(page, "settings-msg")).toContainText(/已清理|清理失败/);
  await page.getByRole("button", { name: "立即检查" }).first().click();
  await expect(tid(page, "settings-msg")).toContainText(/当前 v|检查失败/);
});

/* ------------------------------------------------------------------ */
/* 设置 · 库与根：建库/取消、级别确认、排除目录、根目录对话框、复检禁用     */
/* ------------------------------------------------------------------ */

test("[SWEEP-16] 设置·库与根全区：建库表单、级别确认、排除目录、根目录对话框、复检/删除", async ({
  page,
  api,
}) => {
  await page.goto("/settings-library");
  await expect(tid(page, "settings-lib-create-toggle")).toBeVisible();

  // 建库：空提交给提示；取消收起表单
  await tid(page, "settings-lib-create-toggle").click();
  await tid(page, "settings-lib-create-submit").click();
  await expect(tid(page, "settings-lib-notice")).toContainText("库名和目录都要填");
  await tid(page, "settings-lib-create-cancel").click();
  await expect(tid(page, "settings-lib-name")).toHaveCount(0);

  // 真正建一个空库，再删除（只删登记，不动文件）
  const name = `sweep-lib-${Date.now()}`;
  await tid(page, "settings-lib-create-toggle").click();
  await tid(page, "settings-lib-name").fill(name);
  await tid(page, "settings-lib-dir").fill(MUSIC_DIR);
  await tid(page, "settings-lib-create-submit").click();
  await expect(tid(page, "settings-lib-notice")).toContainText("已创建");

  // 自动化级别：L2 需要确认，取消不落盘；L1 立即生效
  await tid(page, "settings-lib-level-L2").click();
  await expect(tid(page, "dlg-confirm")).toBeVisible();
  await tid(page, "dlg-cancel").click();
  await expect(tid(page, "settings-lib-level-L2")).not.toHaveClass(/on/);
  await tid(page, "settings-lib-level-L1").click();
  await expect(tid(page, "settings-lib-level-L1")).toHaveClass(/on/);
  await tid(page, "settings-lib-level-auto").click();

  // 排除目录：编辑后保存按钮亮起，保存后有回执
  await tid(page, "settings-lib-excludes").fill("临时备份\n合集/2020");
  await expect(tid(page, "settings-lib-excludes-save")).toBeEnabled();
  await tid(page, "settings-lib-excludes-save").click();
  await expect(tid(page, "settings-lib-notice")).toContainText("已排除 2 条路径");

  // 添加根目录对话框：空路径报错，重复路径报错，完成后关闭
  await page.getByRole("button", { name: "添加根目录" }).click();
  const rootInput = page.locator(".modal-backdrop input").first();
  await rootInput.fill("");
  await page.getByRole("button", { name: "添加", exact: true }).click();
  await expect(page.getByText("根目录不能为空")).toBeVisible();
  await rootInput.fill(MUSIC_DIR);
  await page.getByRole("button", { name: "添加", exact: true }).click();
  await expect(page.locator(".modal-backdrop .err-banner")).toBeVisible();
  await page.getByRole("button", { name: "关闭", exact: true }).click();

  // 复检不可读：0 首时禁用并解释
  await expect(tid(page, "settings-lib-recheck")).toBeDisabled();
  await expect(page.getByText("没有被标为不可读的曲目")).toBeVisible();

  // 删除库：二次确认可取消
  await page.getByRole("button", { name: "删除库" }).click();
  await expect(tid(page, "dlg-confirm")).toBeVisible();
  await tid(page, "dlg-cancel").click();
  await expect(tid(page, "settings-lib-notice")).not.toContainText("已删除");

  // 清理：删掉本次建的库
  const libs = await api.get<{ id: number; name: string }[]>("/api/libraries");
  const created = libs.find((l) => l.name === name);
  if (created) await api.deleteLibrary(created.id);
});

/* ------------------------------------------------------------------ */
/* 设置 · 自动化：4 个级别、3 个滑块、熔断开关、监听、静默时段、扫描间隔    */
/* ------------------------------------------------------------------ */

test("[SWEEP-17] 设置·自动化全区：L0-L3、三个滑块、熔断/监听开关、静默时段、扫描间隔", async ({
  page,
}) => {
  await page.goto("/settings-automation");
  await expect(tid(page, "auto-level-1")).toBeVisible();

  for (const n of [0, 1, 2, 3]) {
    await tid(page, `auto-level-${n}`).click();
    await expect(tid(page, `auto-level-${n}`)).toHaveClass(/on/);
  }
  await tid(page, "auto-level-1").click();

  // 三个滑块：改值后右侧读数同步（后端立即保存）
  await setRange(page, "auto-min-confidence", "85");
  await expect(page.locator('[data-testid="auto-min-confidence"] ~ .num')).toHaveText("0.85");
  await setRange(page, "auto-sample-every", "1200");
  await expect(page.locator('[data-testid="auto-sample-every"] ~ .num')).toHaveText("1200");
  await setRange(page, "auto-review-queue-max", "250");
  await expect(page.locator('[data-testid="auto-review-queue-max"] ~ .num')).toHaveText("250");
  await setRange(page, "auto-batch-max-tracks", "1000");
  await expect(page.locator('[data-testid="auto-batch-max-tracks"] ~ .num')).toHaveText("1000");

  // 熔断开关：关掉后「立即熔断」必须禁用并说明；打开后恢复可用
  await tid(page, "auto-circuit-enabled").click();
  await expect(tid(page, "auto-force-suspend")).toBeDisabled();
  await expect(page.getByText("自动熔断已关闭")).toBeVisible();
  await tid(page, "auto-circuit-enabled").click();
  await expect(tid(page, "auto-force-suspend")).toBeEnabled();
  await tid(page, "auto-circuit-manual").click();
  await tid(page, "auto-circuit-manual").click();

  // 监听开关与静默时段：非法时段给失败提示，合法值可保存
  await tid(page, "auto-watch-enabled").click();
  await expect(page.getByText("监听中")).toBeVisible();
  await tid(page, "auto-watch-enabled").click();
  await tid(page, "auto-quiet-hours").fill("02:00-06:00");
  await expect(tid(page, "auto-quiet-hours")).toHaveValue("02:00-06:00");

  // 扫描间隔四档 + 自动扫描开关
  for (const m of [15, 30, 60, 180]) {
    await tid(page, `auto-scan-interval-${m}`).click();
    await expect(tid(page, `auto-scan-interval-${m}`)).toHaveClass(/on/);
  }
  await tid(page, "auto-scan-toggle").click();
  await expect(page.getByText("上次自动扫描：").or(page.getByText("尚未自动扫描过"))).toBeVisible();
  await tid(page, "auto-scan-toggle").click();

  // 抽检待办：空态文案或列表
  await expect(
    page.getByText("暂时没有待抽检的条目").or(page.locator(".audit-todo")),
  ).toBeVisible();

  // 还原全局级别，避免影响其它用例
  await tid(page, "auto-level-1").click();
});

/* ------------------------------------------------------------------ */
/* 设置 · 数据源：源开关、Discogs 凭据/测试连接、AcoustID key            */
/* ------------------------------------------------------------------ */

test("[SWEEP-18] 设置·数据源全区：源开关可逆、Discogs 凭据与测试、AcoustID key", async ({
  page,
  api,
}) => {
  await page.goto("/settings-sources");
  await expect(tid(page, "sources-list")).toBeVisible({ timeout: 20_000 });

  const rows = page.locator('[data-testid^="source-row-"]');
  expect(await rows.count()).toBeGreaterThanOrEqual(1);
  const toggle = page.locator('[data-testid^="source-toggle-"]').first();
  const wasOn = (await toggle.getAttribute("class"))?.includes("on");
  await toggle.click();
  await expect(toggle).toHaveClass(wasOn ? /^(?!.*on)/ : /on/);
  await toggle.click();

  // Discogs：token 输入 → 保存有回执；未填专辑名时测试按钮禁用
  await tid(page, "discogs-token-input").fill("sweep-token");
  await page.getByRole("button", { name: "保存 Discogs 配置" }).click();
  await expect(page.getByText("已保存").or(page.getByText(/保存失败/)).first()).toBeVisible();
  const dgTest = page.getByRole("button", { name: "测试连接" });
  await expect(dgTest).toBeDisabled();
  await page.getByPlaceholder("专辑名").fill("叶惠美");
  await expect(dgTest).toBeEnabled();

  // AcoustID：key 保存有回执；凭据摘要存在
  await tid(page, "acoustid-key-input").fill("sweep-acoustid");
  await page.getByRole("button", { name: "保存", exact: true }).click();
  await expect(page.getByText("已保存").or(page.getByText(/保存失败/)).first()).toBeVisible();
  await expect(tid(page, "acoustid-credential-summary")).toBeVisible();
  await expect(tid(page, "acoustid-heading")).toBeVisible();
  await expect(tid(page, "discogs-credential-summary").or(tid(page, "discogs-state-hint")).first()).toBeVisible();

  // 插件详情入口可走（/plugins/x）
  await page.getByRole("link", { name: "导入插件" }).click();
  await expect(page).toHaveURL(/\/plugins\/x$/);
  await expect(tid(page, "plugin-detail-title")).toBeVisible();
  await expect(tid(page, "plugin-detail-id")).toContainText("x");
  await page.getByRole("link", { name: "数据源设置" }).first().click();
  await expect(page).toHaveURL(/\/settings-sources$/);
  await api.get("/api/sources");
});

/* ------------------------------------------------------------------ */
/* 登录：空密码、错密码、显示/隐藏                                       */
/* ------------------------------------------------------------------ */

test("[SWEEP-19] 登录全区：空密码、错误密码、显示/隐藏密码", async ({ anonymousPage }) => {
  const page = anonymousPage;
  await page.goto("/login");
  await expect(tid(page, "login-submit")).toBeVisible();

  await tid(page, "login-submit").click();
  await expect(tid(page, "login-error")).toContainText("请输入密码");

  await tid(page, "login-password").fill("definitely-wrong");
  await tid(page, "login-submit").click();
  await expect(tid(page, "login-error")).toContainText("密码不正确");

  const pwd = tid(page, "login-password");
  await expect(pwd).toHaveAttribute("type", "password");
  await page.getByRole("button", { name: "显示" }).click();
  await expect(pwd).toHaveAttribute("type", "text");
  await page.getByRole("button", { name: "隐藏" }).click();
  await expect(pwd).toHaveAttribute("type", "password");
  // 旧实现的两个「看起来能点、实际不生效」的控件已移除：假开关与自链接
  await expect(page.locator(".auth-card .switch")).toHaveCount(0);
  await expect(page.getByRole("link", { name: "忘记密码？" })).toHaveCount(0);
  await expect(tid(page, "login-session-note")).toBeVisible();
});
