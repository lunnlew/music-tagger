import { useLocation, useNavigate } from "react-router-dom";
import { parentOf } from "../nav";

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