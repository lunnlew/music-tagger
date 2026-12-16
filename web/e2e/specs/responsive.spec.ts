/**
 * Iter 5 / GitHub #137 — OL-30 响应式四档 + 移动端动作栏 + tap target。
 *
 * 一个 spec 覆盖四个分支：390 / 820 / 1280 / 1440。
 * 每档显式 page.setViewportSize（不依赖 config 的 mobile project），
 * 逐条走 web/src/routes.tsx 的全部路由，统一断言：
 *   - 无横向溢出（documentElement.scrollWidth <= innerWidth + 1）
 *   - 无 console error / pageerror（fixtures 主动 abort 的外部源噪声除外）
 *   - 滚到底后最后一个内容元素不被 footer 盖住（有 footer 的路由）
 *   - 关键按钮触控命中区 >= 24px（只用已有 data-testid）
 *   - 移动端动作栏 390 可见 / 桌面档隐藏（需要源码补 testid，见报告）
 *
 * 契约：selector 只用 tid()/getByRole()，无中文文案、无 :has-text()；
 * 无 waitForTimeout；异步等待用 expect/expect.poll；goto 全部相对路径。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import type { Page } from "playwright/test";
import type { TestApi } from "../helpers/api";
import { tid } from "../helpers/selectors";
import { concreteRoutes } from "../fixtures/routes";

type Branch = "390" | "820" | "1280" | "1440";
type ViewportCase = { branch: Branch; width: number; height: number };

const CASES: ViewportCase[] = [
  { branch: "390", width: 390, height: 844 },
  { branch: "820", width: 820, height: 1180 },
  { branch: "1280", width: 1280, height: 800 },
  { branch: "1440", width: 1440, height: 900 },
];

/** 全部路由的可访问路径，由 `src/routes.tsx` 派生（#497 验收 2，不再手抄一份清单）。 */
/** 用真实曲目 id 打开 /track/:id，避免 404 触发的噪声错误。只读，不改数据。 */
async function realTrackId(api: TestApi): Promise<number> {
  const libraries = await api.listLibraries();
  for (const lib of libraries) {
    const page = await api.get<{ items: Array<{ id: number }> }>(
      `/api/tracks?library_id=${lib.id}&limit=1`,
    );
    if (page.items?.length) return page.items[0].id;
  }
  return 1; // 空库时仍要打开路由（页面会显示空态），不阻断其余 20 条
}

/** 只统计本机（BASE host）错误；外部源是 fixtures 故意 abort 的，不算 app 错误。 */
const BASE_HOST = process.env.BASE ? new URL(process.env.BASE).hostname : "";
function isBaseHost(rawUrl: string): boolean {
  if (!rawUrl || !BASE_HOST) return true;
  try {
    return new URL(rawUrl).hostname === BASE_HOST;
  } catch {
    return true;
  }
}

function watchErrors(page: Page) {
  const consoleErrors: string[] = [];
  const pageErrors: string[] = [];
  page.on("console", (msg) => {
    if (msg.type() !== "error") return;
    const text = msg.text();
    const location = msg.location().url || "";
    if (!isBaseHost(location)) return;
    // 数据源不可用/被关闭时 /api/match 返回 4xx/5xx 是环境与 gate 响应，
    // 不是 JS 缺陷；别让它把响应式回归染红。
    if (/40[39]|50[234]/.test(text) && /\/api\/match/.test(location)) return;
    consoleErrors.push(`${text} @ ${location || "inline"}`);
  });
  page.on("pageerror", (error) => pageErrors.push(String(error)));
  return { consoleErrors, pageErrors };
}

/** AuthGate 首次请求 /api/me 期间只有 loading 文案，必须等外壳/登录表单出现。 */
async function waitForRoute(page: Page, route: string) {
  if (route.startsWith("/login")) {
    await expect(tid(page, "login-submit"), `${route}: 登录表单未渲染`).toBeVisible();
  } else {
    await expect(tid(page, "app-shell"), `${route}: 外壳未渲染`).toBeVisible();
  }
}

async function expectNoHorizontalOverflow(page: Page, route: string) {
  // expect.poll 替代固定 sleep：等布局 stabilise，但最多 3s，失败要快。
  await expect
    .poll(
      async () => {
        const measured = await page.evaluate(() => ({
          scrollWidth: document.documentElement.scrollWidth,
          innerWidth: window.innerWidth,
        }));
        return measured.scrollWidth - measured.innerWidth;
      },
      {
        timeout: 3_000,
        intervals: [100, 250, 500],
        message: `${route}: 横向溢出超过 1px`,
      },
    )
    .toBeLessThanOrEqual(1);
}

/** 滚到底后，主区最后一个可见内容元素的底边不得超过 footer 顶边。 */
async function expectFooterDoesNotCover(page: Page, route: string) {
  const footer = page.getByRole("contentinfo").first();
  if ((await footer.count()) === 0 || !(await footer.isVisible())) return;
  const main = page.getByRole("main").first();
  if ((await main.count()) === 0) return;

  await main.evaluate((root) => {
    // 主区自身、内部滚动容器和 window 都滚到底（不同页面滚动宿主不同）。
    const nodes: Element[] = [root, ...Array.from(root.querySelectorAll("*"))];
    for (const node of nodes) {
      if (!(node instanceof HTMLElement)) continue;
      const style = getComputedStyle(node);
      if (/(auto|scroll)/.test(style.overflowY) && node.scrollHeight > node.clientHeight) {
        node.scrollTop = node.scrollHeight;
      }
    }
    window.scrollTo(0, document.documentElement.scrollHeight);
  });

  const footerTop = await footer.evaluate((el) => el.getBoundingClientRect().top);
  const lastBottom = await main.evaluate((root) => {
    const mainRect = root.getBoundingClientRect();
    let last = Number.NEGATIVE_INFINITY;
    for (const node of Array.from(root.querySelectorAll<HTMLElement>("*"))) {
      const style = getComputedStyle(node);
      if (style.display === "none" || style.visibility === "hidden" || style.position === "fixed") {
        continue;
      }
      const rect = node.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) continue;
      // 只看主区可视范围内的内容；被裁剪的装饰层不算「最后一个内容元素」。
      if (rect.top < mainRect.top - 1 || rect.bottom > mainRect.bottom + 1) continue;
      last = Math.max(last, rect.bottom);
    }
    return last === Number.NEGATIVE_INFINITY ? mainRect.bottom : last;
  });

  expect(
    lastBottom,
    `${route}: 内容底边 ${Math.round(lastBottom)} 越过 footer 顶边 ${Math.round(footerTop)}`,
  ).toBeLessThanOrEqual(footerTop + 1);
}

/** 已有 testid 的关键按钮：三档都要 >= 24px 命中区。 */
async function expectTapTarget(page: Page, testId: string, route: string) {
  const target = tid(page, testId);
  await expect(target, `${route}: ${testId} 不可见`).toBeVisible();
  const box = await target.boundingBox();
  expect(box, `${route}: ${testId} 无 boundingBox`).not.toBeNull();
  expect(box!.width, `${route}: ${testId} 宽度 ${box!.width}`).toBeGreaterThanOrEqual(24);
  expect(box!.height, `${route}: ${testId} 高度 ${box!.height}`).toBeGreaterThanOrEqual(24);
}

/**
 * 移动端动作栏：契约要求用 testid/role，不用 CSS class。
 * #216 缺口 2 已在 AppShell 里挂 `data-testid="mobile-action-bar"`（`.mbar`，≤900px 可见），
 * 所以这里是**硬断言**：元素缺席直接红，不再退回 annotation
 * （annotation 兜底等于「删掉 source 也全绿」，评审已经用反例证明过）。
 */
async function expectMobileActionBar(page: Page, branch: Branch, route: string, visible: boolean) {
  const bar = tid(page, "mobile-action-bar");
  await expect(bar, `${route}: 缺 data-testid="mobile-action-bar"（.mbar 应由 AppShell 渲染）`).toHaveCount(1);
  if (visible) {
    await expect(bar, `${route}: 移动端动作栏应在 ${branch}px 可见`).toBeVisible();
  } else {
    await expect(bar, `${route}: 移动端动作栏应在 ${branch}px 隐藏`).toBeHidden();
  }
}

for (const view of CASES) {
  test(`[OL-30:${view.branch}] ${view.width}px 全部路由无溢出/无错误/底栏不遮挡/tap target/移动动作栏`, async ({
    page,
    api,
  }) => {
    test.setTimeout(180_000); // 全量路由 × 完整页加载，避免误触 config 的 45s
    await page.setViewportSize({ width: view.width, height: view.height });
    expect(page.viewportSize()?.width, "setViewportSize 未生效").toBe(view.width);

    const routes = concreteRoutes(await realTrackId(api));
    expect(routes.length, "路由表应至少覆盖主要页面").toBeGreaterThan(0);

    // /match 会自动请求 /api/match；外部源在 CI/本机沙箱不可达时会回 502，
    // 把响应式回归染红。这里把匹配结果打桩为空候选，保证与网络无关。
    await page.route("**/api/match", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ candidates: [], pick: { best: null, ambiguous: false, margin: 0 } }),
      }),
    );

    const { consoleErrors, pageErrors } = watchErrors(page);
    for (const route of routes) {
      consoleErrors.length = 0;
      pageErrors.length = 0;

      await page.goto(route); // 相对路径，端口来自 BASE
      await waitForRoute(page, route);
      await expectNoHorizontalOverflow(page, route);
      await expectFooterDoesNotCover(page, route);

      if (route === "/login") await expectTapTarget(page, "login-submit", route);
      if (route === "/onboarding") await expectTapTarget(page, "onb-submit", route);
      if (route === "/library") {
        await expectTapTarget(page, "scan-all", route);
        // .mbar 的断点是 ≤900px（responsive.css）：390 与 820 都应可见
        await expectMobileActionBar(page, view.branch, route, view.width <= 900);
      }
      if (route === "/review") {
        await expectMobileActionBar(page, view.branch, route, view.width <= 900);
      }

      expect(consoleErrors, `${route}: console errors`).toEqual([]);
      expect(pageErrors, `${route}: page errors`).toEqual([]);
    }
  });
}

test("[OL-30:tablet-drawer-above-bar] 820px 右抽屉底部让出移动动作栏，不重叠", async ({ page, api }) => {
  const lib = await api.createLibrary(`e2e-drawer-${Date.now()}`, MUSIC_DIR);
  try {
    const scan = await api.scan(lib.id);
    await expect
      .poll(async () => (await api.job(scan.job_id!)).status, {
        timeout: 60_000,
        intervals: [300, 600, 1000],
      })
      .toBe("done");
    await page.setViewportSize({ width: 820, height: 1180 });
    await page.addInitScript((id) => localStorage.setItem("mt.library", String(id)), lib.id);
    await page.goto("/library");
    await expect(tid(page, "app-shell")).toBeVisible();
    const drawer = tid(page, "app-drawer");
    await expect(drawer).toBeVisible();
    const bar = tid(page, "mobile-action-bar");
    await expect(bar).toBeVisible();
    // 抽屉底边不得越过动作栏顶边（旧样式底部被动作栏压住约 55px）。
    await expect
      .poll(
        async () => {
          const d = await drawer.boundingBox();
          const b = await bar.boundingBox();
          if (!d || !b) return Number.POSITIVE_INFINITY;
          return Math.round(d.y + d.height - b.y);
        },
        { timeout: 5_000, intervals: [100, 250] },
      )
      .toBeLessThanOrEqual(1);
  } finally {
    await api.deleteLibrary(lib.id);
  }
});
