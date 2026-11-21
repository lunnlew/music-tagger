/** 21 条路由，与 design/handoff/HANDOFF.md 的路由表一一对应。 */
export interface RouteDef {
  path: string;
  name: string;
  design: string;
}

export const routes: RouteDef[] = [
  { path: "/login", name: "登录", design: "login.html" },
  { path: "/onboarding", name: "添加音乐库", design: "onboarding.html" },
  { path: "/library", name: "曲库", design: "library.html" },
  { path: "/track/:id", name: "编辑曲目", design: "track.html" },
  { path: "/match", name: "匹配", design: "match.html" },
  { path: "/review", name: "复核", design: "review.html" },
  { path: "/encoding", name: "编码修复", design: "encoding.html" },
  { path: "/organize", name: "整理归档", design: "organize.html" },
  { path: "/history", name: "历史版本", design: "history.html" },
  { path: "/jobs", name: "任务中心", design: "jobs.html" },
  { path: "/import", name: "导入", design: "import.html" },
  { path: "/import/map", name: "列映射", design: "import-map.html" },
  { path: "/export", name: "导出", design: "export.html" },
  { path: "/locks", name: "锁管理", design: "locks.html" },
  { path: "/duplicates", name: "重复文件", design: "duplicates.html" },
  { path: "/trash", name: "回收区", design: "trash.html" },
  { path: "/plugins/:id", name: "插件详情", design: "plugin-detail.html" },
  { path: "/settings", name: "通用设置", design: "settings-general.html" },
  {
    path: "/settings-automation",
    name: "自动化设置",
    design: "settings-automation.html",
  },
  { path: "/settings-sources", name: "数据源设置", design: "settings-sources.html" },
  { path: "/settings-library", name: "库与根", design: "settings-library.html" },
];