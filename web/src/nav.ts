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
  "/locks": "锁", "/import": "导入", "/export": "导出", "/jobs": "任务",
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