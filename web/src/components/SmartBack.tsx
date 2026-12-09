import { useLocation, useNavigate } from "react-router-dom";
import { backTarget } from "./backTarget";
import { confirmLeave } from "../guard";
import { t } from "../i18n";

/**
 * 智能返回，优先级：
 * 1) state.from —— 来源页显式指定（工作台跳转、跨模块跳转）；
 * 2) 页面层级父级 —— 保证「曲库 → 单曲 → 历史」逐级退回；
 * 3) 兜底 fallback。
 * 不用 navigate(-1)：历史里前一条可能是刚离开的子页面，会来回横跳。
 *
 * 目标本身由 `backTarget()` 算（纯函数，见该文件；#975 起它可单独测试）。
 */
export function SmartBack({ fallback = "/library" }: { fallback?: string }) {
  const nav = useNavigate();
  const loc = useLocation();
  const from = (loc.state as { from?: string } | null)?.from;
  const target = backTarget({ pathname: loc.pathname, search: loc.search, from });

  // 来源页给目标时 label 本身就是「返回」，别再拼一次（读屏会念「返回返回」）。
  const label = t(target.label);
  const spoken = target.fromState ? label : `${t("返回")}${label}`;
  const go = async () => {
    if (!(await confirmLeave())) return;
    nav(target.to || fallback);
  };

  return (
    <button
      className="btn btn-ghost"
      onClick={() => void go()}
      aria-label={spoken}
      title={spoken}
    >
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
        <path d="m14 6-6 6 6 6" />
      </svg>
      {label}
    </button>
  );
}
