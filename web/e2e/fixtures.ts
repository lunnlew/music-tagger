/**
 * 全系列共享 fixtures。
 *
 * - `page`：默认已登录（注入 mt_session）+ 阻断外部源 —— 绝大多数 spec 用它。
 * - `anonymousPage`：未登录的匿名 page，专给登录/401 相关用例。
 * - `api`：带 session 的 TestApi，供 arrange/assert。
 * - `fixtureLibrary`：一次性库（指向 fixtures/audio），teardown 删除。
 *
 * 端口/路径全部来自 BASE env，绝不硬编码。
 */
import path from "node:path";
import { test as base, expect } from "playwright/test";
import type { Page, APIRequestContext, BrowserContext } from "playwright";
import { TestApi, uniqueName } from "./helpers/api";
import { blockExternal } from "./helpers/external-stub";

/** 测试库指向的音频夹具目录。容器内为 /music；本机可覆盖。 */
export const MUSIC_DIR = process.env.MT_TEST_MUSIC_DIR || "/music";

/**
 * MUSIC_DIR 是**服务端**看到的路径（服务端可能跑在容器里，默认 `/music`）。
 * 用例自己要复制/删除夹具文件时用宿主侧路径：本机把服务端挂在容器里时两者不同，
 * 由 `MT_TEST_MUSIC_HOST_DIR` 指明；同机裸跑时缺省等于 `MUSIC_DIR`。
 *
 * 为什么必须区分：`base_dir` 要传给服务端（容器路径），而 `fs.copyFileSync`
 * 是 Playwright 进程（宿主）在跑。用同一个字符串，必然一边失败。
 */
export const HOST_MUSIC_DIR = process.env.MT_TEST_MUSIC_HOST_DIR || MUSIC_DIR;

/**
 * 拼**服务端**路径（如库根 base_dir）一律用 POSIX 分隔符：Playwright 可能跑在
 * Windows 上而服务端是 Linux 容器，`path.join("/music", dir)` 在 Windows 会
 * 变成 `\music\dir`，容器里就找不到这个目录。
 */
export function serverPath(...parts: string[]): string {
  return path.posix.join(...parts.map((p) => p.replace(/\\/g, "/")));
}

export interface Fixtures {
  authToken: string;
  api: TestApi;
  rawRequest: APIRequestContext;
  /** 已登录的 page（默认） */
  page: Page;
  /** 未登录的匿名 page */
  anonymousPage: Page;
  fixtureLibrary: { id: number; name: string };
}

/** 建一个注入了 cookie 的 context + page，并阻断外部源。 */
async function makeContext(
  browser: import("playwright").Browser,
  opts: {
    baseURL?: string;
    viewport?: { width: number; height: number } | null;
    isMobile?: boolean;
    hasTouch?: boolean;
    token?: string;
  },
): Promise<{ ctx: BrowserContext; page: Page }> {
  const ctx = await browser.newContext({
    locale: "zh-CN",
    baseURL: opts.baseURL,
    viewport: opts.viewport ?? undefined,
    isMobile: opts.isMobile,
    hasTouch: opts.hasTouch,
  });
  if (opts.token) {
    await ctx.addCookies([
      { name: "mt_session", value: opts.token, url: opts.baseURL ?? "http://127.0.0.1/" },
    ]);
  }
  const page = await ctx.newPage();
  await blockExternal(page);
  return { ctx, page };
}

export const test = base.extend<Fixtures>({
  authToken: async ({ request }, use) => {
    const api = new TestApi(request);
    const token = await api.loginToken();
    expect(token, "fixture 登录失败：检查 MT_PASSWORD / BASE").toBeTruthy();
    await use(token!);
  },

  api: async ({ request, authToken }, use) => {
    void authToken; // 依赖 authToken 保证先登录
    await use(new TestApi(request));
  },

  // 覆盖内置 page：默认已登录。viewport/isMobile 跟随 config 的 project。
  page: async ({ browser, baseURL, authToken, viewport, isMobile, hasTouch }, use) => {
    const { ctx, page } = await makeContext(browser, {
      baseURL, viewport, isMobile, hasTouch, token: authToken,
    });
    await use(page);
    await ctx.close();
  },

  anonymousPage: async ({ browser, baseURL, viewport, isMobile, hasTouch }, use) => {
    const { ctx, page } = await makeContext(browser, { baseURL, viewport, isMobile, hasTouch });
    await use(page);
    await ctx.close();
  },

  fixtureLibrary: async ({ api }, use) => {
    const name = uniqueName("e2e");
    const lib = await api.createLibrary(name, MUSIC_DIR);
    await use({ id: lib.id, name });
    await api.deleteLibrary(lib.id);
  },
});

export { expect };
