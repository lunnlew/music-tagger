/**
 * 外部数据源打桩：测试里绝不发真请求到 MB / Discogs / QQ / AcoustID 等。
 * 用 page.route 拦截非本机 host，返回可预期的空结果或 503（用于 T53 冷却场景）。
 */
import type { Page, Route } from "playwright";

const LOCAL_HOSTS = ["127.0.0.1", "localhost", "0.0.0.0"];

function isLocal(url: URL): boolean {
  return LOCAL_HOSTS.includes(url.hostname) || url.hostname.endsWith(".local");
}

/** 阻断一切非本机请求（默认），避免外部源抖动影响 CI。 */
export async function blockExternal(page: Page): Promise<void> {
  await page.route("**/*", async (route: Route) => {
    const url = new URL(route.request().url());
    if (isLocal(url)) return route.continue();
    await route.abort("blockedbyclient");
  });
}

/**
 * 让指定 host 返回 503（模拟限流/冷却）。返回取消函数。
 * 用法：const unstub = await stubHost503(page, "musicbrainz.org");
 */
export async function stubHost503(page: Page, hostFragment: string): Promise<() => Promise<void>> {
  const pattern = `**/*${hostFragment}**`;
  await page.route(pattern, (route) =>
    route.fulfill({ status: 503, contentType: "application/json", body: '{"error":"stub 503"}' }),
  );
  return () => page.unroute(pattern);
}
