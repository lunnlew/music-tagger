/**
 * 全站路由表 —— **单一来源**（#497 验收 2）。
 *
 * 这里声明 App 真正注册的每一条路径。用它做三件事：
 *   1. `App.tsx` 只给 `status: "placeholder"` 的路径渲染占位页，不再手写排除清单；
 *      别名只按 `redirectTo` 渲染，没有第二份「别名 → 组件」映射；
 *   2. `lib/titleForPath.ts` 的页面名与本表逐条一致 —— 它为了保持零依赖（Node 原生
 *      TS 直跑测试）自己留了一份 `PAGE_NAMES`，一致性由 `routes-sync` 用例钉住；
 *   3. `web/e2e/fixtures/routes.ts` 的路由清单由本表派生，e2e 不再各抄 21 条。
 *
 * 新增/删除一条路由要动的地方（都有机械拦截，不靠人记）：
 *   - `App.tsx` 的元素映射：`Partial<Record<string, ReactNode>>`，`tsc` **不会**因缺键报错；
 *     漏了会在启动时被 `assertTableMatchesElements()` 抛错，e2e 也会红；
 *   - 页面/别名名单：`npm test` 的 `routes-sync.test.mjs` 显式钉住，改一条就要改清单；
 *   - 页面名：`titleForPath` 的 `PAGE_NAMES` 由同一条 routes-sync 用例逐条比对。
 *
 * 「路由表与实际不符」的历史根因：三处各有一份清单（本表 21 条、App.tsx 25 条手写、
 * 两份 e2e 各自的 21 条数组），改一处另外两处不动。
 */

/** `page` = 有真实页面；`placeholder` = 路由骨架就绪、等真实实现；`alias` = 重定向。 */
export type RouteStatus = "page" | "placeholder" | "alias";

export interface RouteDef {
  /** react-router 路径；动态段用 `:id`。 */
  path: string;
  /** 页面名（导航面包屑 / document.title / 占位页标题共用这一份）。 */
  name: string;
  status: RouteStatus;
  /** 对应设计稿文件名（`design/` 下）。别名与纯重定向没有独立设计稿。 */
  design?: string;
  /** `alias` 的重定向目标（含查询串）。 */
  redirectTo?: string;
}

/**
 * 路由表的字面量类型版本：`RoutePath` 由它派生。
 * 用 `satisfies` 而不是 `: RouteDef[]`，否则 path 会被拓宽成 `string`，丢失字面量。
 */
const ROUTE_TABLE = [
  // 根路径：入口重定向到曲库，但本身也是可访问深链（保留在表里，e2e 逐条走）。
  { path: "/", name: "曲库", status: "alias", redirectTo: "/library" },
  { path: "/login", name: "登录", status: "page", design: "login.html" },
  { path: "/onboarding", name: "添加音乐库", status: "page", design: "onboarding.html" },
  { path: "/library", name: "曲库", status: "page", design: "library.html" },
  { path: "/track/:id", name: "编辑曲目", status: "page", design: "track.html" },
  { path: "/match", name: "匹配", status: "page", design: "match.html" },
  { path: "/review", name: "复核", status: "page", design: "review.html" },
  { path: "/encoding", name: "编码修复", status: "page", design: "encoding.html" },
  { path: "/organize", name: "整理归档", status: "page", design: "organize.html" },
  { path: "/history", name: "历史版本", status: "page", design: "history.html" },
  { path: "/jobs", name: "任务中心", status: "page", design: "jobs.html" },
  { path: "/import", name: "导入", status: "page", design: "import.html" },
  { path: "/export", name: "导出", status: "page", design: "export.html" },
  { path: "/trash", name: "回收区", status: "page", design: "trash.html" },
  // 曲库内的原地筛选视图：没有独立页面，重定向带查询串。
  { path: "/duplicates", name: "重复文件", status: "page", design: "duplicates.html" },
  { path: "/locks", name: "锁管理", status: "alias", design: "locks.html", redirectTo: "/library?smart=locked" },
  // 列映射已并入 /import 的真实预演页，旧深链保留为重定向：深链刷新仍然可用，不是死路由。
  { path: "/import/map", name: "列映射", status: "alias", design: "import-map.html", redirectTo: "/import" },
  // 真实页面已实现，但设计稿阶段没有单独出稿（沿用所在屏的框架）。
  { path: "/gaps", name: "缺口", status: "page" },
  { path: "/logs", name: "日志", status: "page" },
  // 第三方插件运行时推迟至 V2（2026-12-16 人工裁决）；旧插件说明页已移除，
  // 保留旧深链为显式重定向，落到真实可用的数据源设置。
  { path: "/plugins/:id", name: "插件", status: "alias", redirectTo: "/settings-sources" },
  { path: "/settings", name: "通用设置", status: "page", design: "settings-general.html" },
  { path: "/settings-automation", name: "自动化设置", status: "page", design: "settings-automation.html" },
  { path: "/settings-sources", name: "数据源设置", status: "page", design: "settings-sources.html" },
  { path: "/settings-library", name: "库与根", status: "page", design: "settings-library.html" },
  { path: "/settings-tuning", name: "调优设置", status: "page" },
] satisfies RouteDef[];

export type RoutePath = (typeof ROUTE_TABLE)[number]["path"];

export const routes: RouteDef[] = ROUTE_TABLE;

/** 占位页清单：`App.tsx` 只给这些路径渲染 `<Placeholder>`。 */
export const placeholderRoutes = routes.filter((r) => r.status === "placeholder");

/** 重定向清单：`path → 目标`。 */
export const aliasRoutes = routes.filter(
  (r): r is RouteDef & { redirectTo: string } =>
    r.status === "alias" && typeof r.redirectTo === "string",
);
