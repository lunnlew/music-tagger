import { useLocation, useNavigate } from "react-router-dom";

/**
 * 智能返回：
 * 1) 有 state.from（页面指明了来源）→ 回来源页；
 * 2) 有浏览器历史（非首屏直达）→ navigate(-1)；
 * 3) 首屏直达、无来源 → 回曲库。
 * 这样从「曲库 → 单曲 → 历史」能逐级退回，而不是每次都回曲库。
 */
export function SmartBack({ fallback = "/library" }: { fallback?: string }) {
  const nav = useNavigate();
  const loc = useLocation();
  const from = (loc.state as { from?: string } | null)?.from;

  const go = () => {
    if (from) {
      nav(from);
      return;
    }
    if (loc.key !== "default") {
      nav(-1);
      return;
    }
    nav(fallback);
  };

  return (
    <button className="btn btn-ghost" onClick={go} aria-label="返回上一页">
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
        <path d="m14 6-6 6 6 6" />
      </svg>
      返回
    </button>
  );
}
