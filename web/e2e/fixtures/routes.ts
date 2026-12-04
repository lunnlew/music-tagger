/**
 * e2e 用的路由清单 —— 由 `src/routes.tsx` 派生（#497 验收 2）。
 *
 * 之前 `auth-routes.spec.ts` 与 `responsive.spec.ts` 各抄了一份 21 条数组，
 * 与路由表实际内容已经不符（`/gaps`、`/logs`、`/settings-tuning` 早就是真实页面，
 * `/plugins` 也只测了硬编码的 `/plugins/x`）。现在只有一份来源：
 * 路由表加一条，两个 spec 自动跟着走（另由 `scripts/routes-sync.test.mjs` 钉住）。
 *
 * 带 `:id` 的路径在运行时用**真实 id** 替换，不写死 `/track/1`：
 * 写死的 id 在没有该曲目的库上会渲染空态，把「路由不可达」和「库里没数据」混为一谈。
 */
import { routes } from "../../src/routes";

/** 真实库里用来替换 `:id` 的曲目 id；取不到时用 0（合法深链，页面给空态）。 */
export function concretePath(path: string, trackId: number, libraryId = 0): string {
  const withTrack = path.replace(":trackId", String(trackId));
  if (withTrack === "/track/:id") return `/track/${trackId}`;
  if (withTrack === "/plugins/:id") return `/plugins/builtin-${libraryId}`;
  return withTrack;
}

/** 全部路由的模板（保留 `:id`），顺序与路由表一致。 */
export function routeTemplates(): string[] {
  return routes.map((r) => r.path);
}

/** 全部路由的可访问路径（`:id` 已替换）。 */
export function concreteRoutes(trackId: number, libraryId = 0): string[] {
  return routeTemplates().map((p) => concretePath(p, trackId, libraryId));
}

/** 具体路径 → 路由表里的模板（`/track/42` → `/track/:id`）；找不到返回 null。 */
export function templateFor(path: string): string | null {
  for (const t of routeTemplates()) {
    if (!t.includes(":")) {
      if (t === path) return t;
      continue;
    }
    const re = new RegExp(`^${t.replace(/[.*+?^${}()|[\]\\]/g, "\\$&").replace(":id", "[^/]+")}$`);
    if (re.test(path)) return t;
  }
  return null;
}

/**
 * 页面专属锚点：证明这一屏**渲染的是它自己**，而不只是「没有占位页」（#497 验证残余 2）。
 *
 * 反例：把 `/settings-tuning` 改成 alias → `/settings` 后，用户从「调优设置」变成
 * 「通用设置」，而当时「不是占位页 + 标题正确」两条断言都还是绿的。
 * 设置页共用 `SettingsShell`，所以用 `data-settings-section` 区分分区。
 *
 * 只列有稳定锚点的页面；其余页面由「外壳出现 + 无占位页 + document.title 正确」覆盖。
 */
export const PAGE_ANCHORS: Record<
  string,
  { testId: string; attr?: { name: string; value: string } }
> = {
  "/settings": { testId: "settings-h1", attr: { name: "data-settings-section", value: "general" } },
  "/settings-automation": {
    testId: "settings-h1",
    attr: { name: "data-settings-section", value: "automation" },
  },
  "/settings-sources": {
    testId: "settings-h1",
    attr: { name: "data-settings-section", value: "sources" },
  },
  "/settings-tuning": {
    testId: "settings-h1",
    attr: { name: "data-settings-section", value: "tuning" },
  },
  "/settings-library": {
    testId: "settings-h1",
    attr: { name: "data-settings-section", value: "library" },
  },
  "/plugins/:id": { testId: "plugin-detail-id" },
  // 列表在空库/接口失败时换成错误态，但刷新按钮始终在（页面本身的锚点）。
  "/gaps": { testId: "gaps-refresh" },
};
