/** 全站导航地图：工作台、命令面板、面包屑共用同一份定义。 */
export type NavItem = { to: string; label: string; note: string; needsTrack?: boolean };
export type NavGroup = { title: string; items: NavItem[] };

/**
 * 按用户任务分组。needsTrack 的页面必须带曲目上下文，
 * 不能盲跳（否则会打开 /track/0 这类坏页面）。
 */
export const WORKBENCH_GROUPS: NavGroup[] = [
  {
    title: "曲库作业",
    items: [
      { to: "/library", label: "曲库", note: "浏览与管理曲目" },
      { to: "/match", label: "匹配", note: "查源对齐元数据", needsTrack: true },
      { to: "/review", label: "复核", note: "处理低置信结果" },
      { to: "/track/0", label: "单曲编辑", note: "手动改标签与歌词", needsTrack: true },
      { to: "/history", label: "历史版本", note: "查看与回退版本", needsTrack: true },
    ],
  },
  {
    title: "整理与元数据",
    items: [
      { to: "/encoding", label: "编码修复", note: "乱码检测与修复" },
      { to: "/organize", label: "整理归档", note: "按模板重命名移动" },
      { to: "/duplicates", label: "重复文件", note: "找出重复曲目" },
      { to: "/locks", label: "锁管理", note: "保护字段与文件" },
    ],
  },
  {
    title: "数据流转",
    items: [
      { to: "/import", label: "导入", note: "CSV 并入曲库" },
      { to: "/export", label: "导出", note: "CSV / JSON / M3U8" },
      { to: "/jobs", label: "任务中心", note: "进度与后台任务" },
      { to: "/suggestions", label: "刮削建议", note: "逐条确认后写入" },
      { to: "/logs", label: "日志", note: "服务端真实日志" },
      { to: "/trash", label: "回收区", note: "恢复与清理" },
    ],
  },
  {
    title: "系统",
    items: [
      { to: "/onboarding", label: "添加音乐库", note: "建库与首次扫描" },
      { to: "/settings", label: "通用设置", note: "外观 / 语言 / 备份" },
      { to: "/settings-library", label: "库与根目录", note: "登记磁盘与 NAS" },
      { to: "/settings-automation", label: "自动化", note: "级别与阈值" },
      { to: "/settings-sources", label: "数据源", note: "开关与可信度" },
      { to: "/plugins/x", label: "插件", note: "内置源说明" },
    ],
  },
];

export const PAGE_NAME: Record<string, string> = {
  "/library": "曲库", "/match": "匹配", "/review": "复核", "/track": "单曲",
  "/history": "历史", "/encoding": "编码", "/organize": "整理", "/duplicates": "去重",
  "/locks": "锁", "/import": "导入", "/export": "导出", "/jobs": "任务", "/logs": "日志", "/suggestions": "刮削建议",
  "/trash": "回收", "/onboarding": "建库", "/settings": "设置",
  "/settings-library": "库设置", "/settings-automation": "自动化", "/settings-sources": "数据源",
  "/plugins": "插件",
};

export function pageNameOf(pathname: string) {
  for (const [k, v] of Object.entries(PAGE_NAME)) {
    if (pathname === k || pathname.startsWith(k + "/")) return v;
  }
  return "工作台";
}

/**
 * 把「需要曲目」的条目解析成真实地址。
 * 返回 null 表示当前没有可用曲目，调用方应提示而不是跳转。
 */
export function resolvePageTo(to: string, libraryId: number, firstTrackReady: boolean, firstTrackId?: number) {
  if (to === "/track/0" || to === "/match" || to === "/history") {
    if (!libraryId) return "/onboarding";
    if (!firstTrackReady || !firstTrackId) return null;
    if (to === "/track/0") return `/track/${firstTrackId}`;
    if (to === "/match") return `/match?track=${firstTrackId}`;
    return `/history?track=${firstTrackId}`;
  }
  return to;
}

/** 页面层级父级：返回永远退一层，不在兄弟页之间横跳。 */
export function parentOf(pathname: string, search: string): { to: string; label: string } {
  if (pathname.startsWith("/track/")) return { to: "/library", label: "曲库" };
  if (pathname === "/history") {
    const track = new URLSearchParams(search).get("track");
    if (track && track !== "0") return { to: `/track/${track}`, label: "单曲" };
    return { to: "/library", label: "曲库" };
  }
  if (pathname === "/match") return { to: "/library", label: "曲库" };
  if (pathname === "/import/map") return { to: "/import", label: "导入" };
  if (pathname.startsWith("/settings-")) return { to: "/settings", label: "设置" };
  if (pathname === "/plugins" || pathname.startsWith("/plugins/")) {
    return { to: "/settings-sources", label: "数据源" };
  }
  return { to: "/library", label: "曲库" };
}

/** 每个功能页一条线性图标路径（24 网格，stroke 1.75），供工作台与命令面板共用。 */
export const PAGE_ICON: Record<string, string> = {
  "/library": "M4 19V6a2 2 0 0 1 2-2h9l5 5v10a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2ZM8 13h8M8 17h5",
  "/match": "m12 3 1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9Z",
  "/review": "M5 12.5 10 17.5 19 7",
  "/track": "M9 18V6l10-2v12M9 18a2 2 0 1 1-4 0 2 2 0 0 1 4 0Zm10-2a2 2 0 1 1-4 0 2 2 0 0 1 4 0Z",
  "/history": "M3 12a9 9 0 1 0 3-6.7M3 5v5h5M12 8v4l3 2",
  "/encoding": "M4 7h16M4 12h10M4 17h13",
  "/organize": "M3 7h7l2 3h9v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z",
  "/duplicates": "M8 3v6M16 3v6M5 9h14l-1.2 9.6A2 2 0 0 1 15.8 21H8.2a2 2 0 0 1-2-1.4Z",
  "/locks": "M6 11V8a6 6 0 0 1 12 0v3M5 11h14v9a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1Z",
  "/import": "M12 3v10m0 0 4-4m-4 4-4-4M4 17v3h16v-3",
  "/export": "M12 15V5m0 0 4 4m-4-4-4 4M4 17v3h16v-3",
  "/jobs": "M4 5h16M4 12h16M4 19h10",
  "/trash": "M4 7h16M9 7V5h6v2M6 7l1 13h10l1-13",
  "/onboarding": "M12 5v14M5 12h14",
  "/settings": "M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6Zm7.4 0a1.7 1.7 0 0 0 .3 1.9l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.9-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.9.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.9 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1A1.7 1.7 0 0 0 4.6 9a1.7 1.7 0 0 0-.3-1.9l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.9.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.9-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.9V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1Z",
  "/plugins": "M10 4h4v3a2 2 0 1 0 4 0V4h2v6h-3a2 2 0 1 0 0 4h3v6h-6v-3a2 2 0 1 0-4 0v3H4v-6h3a2 2 0 1 0 0-4H4V4h6Z",
};

export function iconOf(path: string) {
  if (path.startsWith("/track")) return PAGE_ICON["/track"];
  if (path.startsWith("/plugins")) return PAGE_ICON["/plugins"];
  if (path.startsWith("/settings-")) return PAGE_ICON["/settings"];
  return PAGE_ICON[path] ?? PAGE_ICON["/library"];
}