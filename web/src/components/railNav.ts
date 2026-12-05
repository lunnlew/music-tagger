/**
 * 左栏导航的**单一数据源**（#494 验收 1）。
 *
 * 为什么单独成文件而不写在 `StageRail.tsx` 里：
 * 左栏是「一个页面只出现一次」的唯一导航，它漏掉一条路径就等于那个功能
 * 没有入口——2026-12-03 的体验评审里，「编码修复」只能从 Ctrl+K 命令面板进，
 * 「导出」藏在导入页的内链里，都属于这类漏。这类漏靠肉眼看渲染结果发现不了，
 * 需要一个**不渲染 DOM 也能跑**的清单给用例断言，所以数据放在这里，
 * `StageRail.tsx` 只负责画。
 *
 * 断言在 `web/scripts/rail-coverage.test.mjs`：
 * 每条 page 路由要么在左栏出现，要么在 `IN_PAGE_ENTRY` 里写明它从哪个页面内部发起。
 */
export interface RailItem {
  /** react-router 路径，可带查询串（`/library?view=artists`） */
  to: string;
  /** i18n key（词典见 `i18n/dict.*`） */
  label: string;
  /** 左栏条目的稳定挂点（e2e 与用例都按它定位，不碰中文文案） */
  testid: string;
  /** 24 网格线性图标的 path 数据 */
  icon: string;
}

export interface RailGroup {
  label: string;
  items: RailItem[];
}

/**
 * 分组规则（2026-11-26 用户确认，别自行合并）：
 * - 一个页面只在这里出现一次，页面内部不再有第二套导航；
 * - 「处理流程」阶段块不占常驻导航（它是状态展示），进度归任务条；
 * - 设置的各个分区只留一个入口 —— 同一份子导航在 5 个设置页重复出现过。
 */
export const RAIL_GROUPS: RailGroup[] = [
  {
    label: "曲库",
    items: [
      { to: "/library", label: "全部曲目", testid: "rail-library", icon: "M4 19V6a2 2 0 0 1 2-2h9l5 5v10a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2Z" },
      { to: "/review", label: "待复核", testid: "rail-review", icon: "M3 12a9 9 0 1 0 3-6.7M3 5v5h5" },
      { to: "/organize", label: "整理归档", testid: "rail-organize", icon: "M3 7h7l2 3h9v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z" },
      { to: "/encoding", label: "编码修复", testid: "rail-encoding", icon: "M4 7h16M4 12h10M4 17h13" },
      { to: "/gaps", label: "缺口", testid: "rail-gaps", icon: "M12 8v5m0 3h.01M12 3a9 9 0 1 1 0 18 9 9 0 0 1 0-18Z" },
    ],
  },
  {
    // 原设计 §10.1 的「浏览」分组：按维度看同一个曲库。
    // 三个视图都落在曲库页（?view=），不是独立页面。
    label: "浏览",
    items: [
      { to: "/library?view=artists", label: "艺术家", testid: "rail-artists", icon: "M12 8a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7Zm-7 12c0-3.5 3-6 7-6s7 2.5 7 6" },
      { to: "/library?view=albums", label: "专辑", testid: "rail-albums", icon: "M12 20a8 8 0 1 0 0-16 8 8 0 0 0 0 16Zm0-5.5a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5Z" },
      { to: "/library?view=folders", label: "文件夹", testid: "rail-folders", icon: "M3 7h7l2 3h9v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z" },
    ],
  },
  {
    label: "数据",
    items: [
      { to: "/import", label: "导入导出", testid: "rail-import", icon: "M12 3v10m0 0 4-4m-4 4-4-4M4 17v3h16v-3" },
      // 「导出」原来只藏在导入页的内链里：用户想导出时得先想到「去导入页找」。
      { to: "/export", label: "导出", testid: "rail-export", icon: "M12 15V5m0 0 4 4m-4-4-4 4M4 17v3h16v-3" },
      { to: "/history", label: "历史版本", testid: "rail-history", icon: "M3 12a9 9 0 1 0 3-6.7M3 5v5h5" },
      // #491：重复文件原来是 /library?smart=duplicate 的别名，现在有真实页面（分组 + A/B 对照），
      // 左栏必须有入口——否则「有页面但用户找不到」正是 #494 要消灭的那类漏。
      { to: "/duplicates", label: "重复文件", testid: "rail-duplicates", icon: "M9 9h10v10H9zM5 15H3V3h12v2" },
      { to: "/trash", label: "回收区", testid: "rail-trash", icon: "M4 7h16M9 7V5h6v2M6 7l1 13h10l1-13" },
    ],
  },
  {
    // 「任务」「日志」原来单独一组，合并进「数据」减少分组层级
    label: "工具",
    items: [
      { to: "/jobs", label: "任务", testid: "rail-jobs", icon: "M4 6h16M4 12h16M4 18h10" },
      { to: "/logs", label: "日志", testid: "rail-logs", icon: "M4 5h16v14H4zM8 9h8M8 13h5" },
    ],
  },
  {
    // 设置的各个分区在设置页内部切换（同一套 tabs 视觉），
    // 左栏只留一个入口 —— 否则同一个功能在两处出现。
    label: "设置",
    items: [
      { to: "/settings", label: "设置", testid: "rail-settings", icon: "M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6Zm7.4 0a1.7 1.7 0 0 0 .3 1.9l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.9-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1-1.5 1.7 1.7 0 0 0-1.9.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0-.3-1.9 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1 1.7 1.7 0 0 0-.3-1.9l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.9.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.9-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.9V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1Z" },
    ],
  },
];

/** 左栏里出现过的路径（去掉查询串，按 `/track/:id` 这类动态段原样保留）。 */
export function railPaths(groups: RailGroup[] = RAIL_GROUPS): string[] {
  const out = new Set<string>();
  for (const g of groups) {
    for (const it of g.items) out.add(it.to.split("?")[0]);
  }
  return [...out];
}

/**
 * 不在左栏、也不是「页内入口」，而是**门禁重定向**到达的页面。
 *
 * `/login` 不是用户从某个页面点进去的：任何受保护页面在未登录时由 `AuthGate`
 * 重定向过来。把它塞进 `IN_PAGE_ENTRY` 会让人以为某处有个「去登录」按钮，
 * 所以单独一档，只登记、不假装有入口。
 */
export const GATE_ROUTES: string[] = ["/login"];

/**
 * 不在左栏、但从某个页面内部发起的入口（`via` 是发起点的路由）。
 *
 * 只登记**真的存在入口**的页面：`/match` 有曲库「查标签」与批量条「匹配」、
 * `/onboarding` 从「库与根」的空态进、设置的各分区从「设置」页的 tabs 进。
 * 登记在这里的路径不要求左栏有入口；反过来，左栏有的路径也不许再登记
 * （用例会拦，防止两份清单各自漂移）。
 */
export const IN_PAGE_ENTRY: { path: string; via: string }[] = [
  { path: "/track/:id", via: "/library" },
  { path: "/match", via: "/library" },
  { path: "/onboarding", via: "/settings-library" },
  { path: "/plugins/:id", via: "/settings-sources" },
  { path: "/settings-automation", via: "/settings" },
  { path: "/settings-sources", via: "/settings" },
  { path: "/settings-library", via: "/settings" },
  { path: "/settings-tuning", via: "/settings" },
];
