import { createElement } from "react";
import type { FieldAlternative } from "./acceptTargets";

/**
 * 多源冲突的备选候选（#99）：同一字段、另一个来源给出的**不同**值。
 *
 * 融合规则会挑一个来源的值写进顶层提案；落选值只留在 `alternatives` 里。
 * 不把它们显示出来，用户看到的就是「只剩一个答案」，无从判断这条建议该不该接受——
 * #99 的验收要求 alternatives 在复核界面可见，这个组件就是那个出口。
 *
 * 备选由调用方用 `conflictingAlternatives` 算好传进来（同值已滤掉）：
 * 组件只负责渲染，`node --test` 才能用 `renderToStaticMarkup` 直接断言
 * （`web/scripts/review-conflict-view.test.mjs`）。与 `components/MobileActionBar.ts`
 * 同因用 `.ts` + `createElement`——node 的类型剥离不认识 `.tsx`。
 */
export function ConflictAlternatives({
  alternatives,
  field,
  label,
}: {
  alternatives: readonly FieldAlternative[];
  field: string;
  /** 分节标题由页面注入（与 `reasonLabel(reason, t)` 同一做法：可测模块不直接依赖 i18n） */
  label: string;
}) {
  if (alternatives.length === 0) return null;
  return createElement(
    "div",
    { className: "rv-alts", "data-testid": `review-conflict-alt-${field}` },
    createElement("span", { className: "mlabel" }, label),
    alternatives.map((a) =>
      createElement(
        "div",
        { className: "shell-kv", key: `${a.source}:${a.value}` },
        createElement("span", { className: "k" }, a.source),
        createElement("span", { className: "v" }, a.value),
      ),
    ),
  );
}
