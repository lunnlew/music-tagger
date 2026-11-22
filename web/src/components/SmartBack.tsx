import { useLocation, useNavigate } from "react-router-dom";

/**
 * 页面层级：返回永远退一层，而不是沿着浏览器历史来回横跳。
 * 例如 曲库 → 单曲 → 历史，在历史页点返回回到单曲，在单曲页点返回回到曲库。
 */
function parentOf(pathname: string, search: string): { to: string; label: string } {
  if (pathname.startsWith("/track/")) {
    return { to: "/library", label: "曲库" };
  }
  if (pathname === "/history") {
    const track = new URLSearchParams(search).get("track");
    if (track && track !== "0") return { to: `/track/${track}`, label: "单曲" };
    return { to: "/library", label: "曲库" };
  }
  if (pathname === "/match") {
    return { to: "/library", label: "曲库" };
  }
  if (pathname === "/import/map") {
    return { to: "/import", label: "导入" };
  }
  if (pathname.startsWith("/settings-")) {
    return { to: "/settings", label: "设置" };
  }
  if (pathname === "/plugins" || pathname.startsWith("/plugins/")) {
    return { to: "/settings-sources", label: "数据源" };
  }
  return { to: "/library", label: "曲库" };
}

/**
 * 智能返回，优先级：
 * 1) state.from —— 来源页显式指定（工作台跳转、跨模块跳转）；
 * 2) 页面层级父级 —— 保证「曲库 → 单曲 → 历史」逐级退回；
 * 3) 兜底 /library。
 * 不用 navigate(-1)：历史里前一条可能是刚离开的子页面，会来回横跳。
 */
export function SmartBack({ fallback = "/library" }: { fallback?: string }) {
  const nav = useNavigate();
  const loc = useLocation();
  const from = (loc.state as { from?: string } | null)?.from;
  const parent = parentOf(loc.pathname, loc.search);

  const here = loc.pathname + loc.search;
  const hasFrom = !!from && from !== here;
  const target = hasFrom ? from : parent.to;
  const label = hasFrom ? "返回" : parent.label;

  return (
    <button
      className="btn btn-ghost"
      onClick={() => nav(target || fallback)}
      aria-label={`返回${label}`}
      title={`返回${label}`}
    >
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
        <path d="m14 6-6 6 6 6" />
      </svg>
      {label}
    </button>
  );
}