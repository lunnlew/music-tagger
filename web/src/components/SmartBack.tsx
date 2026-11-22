import { useLocation, useNavigate } from "react-router-dom";
import { parentOf } from "../nav";
import { confirmLeave } from "../guard";
import { t } from "../i18n";

/**
 * 智能返回，优先级：
 * 1) state.from —— 来源页显式指定（工作台跳转、跨模块跳转）；
 * 2) 页面层级父级 —— 保证「曲库 → 单曲 → 历史」逐级退回；
 * 3) 兜底 fallback。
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

  const go = async () => {
    if (!(await confirmLeave())) return;
    nav(target || fallback);
  };

  return (
    <button
      className="btn btn-ghost"
      onClick={() => void go()}
      aria-label={`${t("返回")}${t(label)}`}
      title={`${t("返回")}${t(label)}`}
    >
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
        <path d="m14 6-6 6 6 6" />
      </svg>
      {t(label)}
    </button>
  );
}