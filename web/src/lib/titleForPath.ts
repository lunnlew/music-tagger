/**
 * 页面标题映射（#486 验收 3）。
 *
 * 纯函数：路径 → document.title。React 侧由 <DocumentTitle /> 调 useLocation 后写入；
 * 这里不 import i18n，翻译函数由调用方注入，node:test 可以直接 import 本文件。
 *
 * 格式与设计稿一致：`<页面名> · 音橱 Music Shelf`（design/music-shelf-ui/*.html 的 <title>）。
 */

/** 品牌名按设计稿固定（proper noun），不随界面语言翻译。 */
export const BRAND = "音橱 Music Shelf";

/** 静态路由的页面名；与 routes.tsx 的 name 一致，另补 /gaps、/logs、/settings-tuning。 */
const PAGE_NAMES: Record<string, string> = {
  "/": "曲库",
  "/login": "登录",
  "/onboarding": "添加音乐库",
  "/library": "曲库",
  "/match": "匹配",
  "/review": "复核",
  "/encoding": "编码修复",
  "/organize": "整理归档",
  "/history": "历史版本",
  "/jobs": "任务中心",
  "/import": "导入",
  "/import/map": "列映射",
  "/export": "导出",
  "/locks": "锁管理",
  "/duplicates": "重复文件",
  "/trash": "回收区",
  "/settings": "通用设置",
  "/settings-automation": "自动化设置",
  "/settings-sources": "数据源设置",
  "/settings-library": "库与根",
  "/settings-tuning": "调优设置",
  "/logs": "日志",
  "/gaps": "缺口",
};

/** 动态路由：/track/:id、/plugins/:id。 */
const DYNAMIC_PAGES: [RegExp, string][] = [
  [/^\/track\/[^/]+$/, "编辑曲目"],
  [/^\/plugins\/[^/]+$/, "插件详情"],
];

export type Translator = (key: string) => string;

function normalizePath(pathname: string): string {
  if (!pathname) return "/";
  // 去掉查询串 / hash（useLocation().pathname 本来就没有，纯函数也接受完整 URL 路径）
  const clean = pathname.split(/[?#]/)[0];
  if (clean.length > 1 && clean.endsWith("/")) return clean.replace(/\/+$/, "") || "/";
  return clean;
}

/** 路径对应的页面名；未知路由返回 null。 */
export function pageNameForPath(pathname: string): string | null {
  const path = normalizePath(pathname);
  if (PAGE_NAMES[path]) return PAGE_NAMES[path];
  for (const [re, name] of DYNAMIC_PAGES) {
    if (re.test(path)) return name;
  }
  return null;
}

/**
 * document.title：已知路由 = `<页面名> · 音橱 Music Shelf`，未知路由回落品牌名。
 * tr 默认恒等，测试断言中文原文；应用里传 i18n 的 t。
 */
export function titleForPath(pathname: string, tr: Translator = (s) => s): string {
  const name = pageNameForPath(pathname);
  return name ? `${tr(name)} · ${BRAND}` : BRAND;
}
