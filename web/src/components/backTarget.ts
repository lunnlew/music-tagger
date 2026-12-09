import { parentOf } from "../nav";

/**
 * 返回按钮「按下去会去哪里」的纯函数版本（#975）。
 *
 * 优先级（与 `SmartBack` 的注释同一套，抽出来是为了能在 node 里直接断言**目标**，
 * 而不是只看渲染出来的文案）：
 *
 * 1) `state.from` —— 来源页显式指定（单曲页 → 历史版本会把 `/track/N` 带过来）；
 * 2) 页面层级父级 —— `parentOf()`，保证逐级退回，不在兄弟页之间横跳；
 * 3) 调用方的 `fallback` 由 `SmartBack` 兜底（这里只给出前两级里可用的那一级）。
 *
 * 不用 `navigate(-1)`：浏览器历史里的前一条可能是刚离开的子页面，会来回横跳。
 */
export type BackTarget = {
  /** 按返回要去哪里；空串表示两级都没给（调用方用 fallback）。 */
  to: string;
  /** i18n key（中文原文）：`返回` = 来源页给的、`曲库` / `单曲` … = 父级页名。 */
  label: string;
  /** true = 目标是来源页给的 `state.from`，不是层级父级。 */
  fromState: boolean;
};

export function backTarget(input: {
  pathname: string;
  search?: string;
  from?: string | null;
}): BackTarget {
  const { pathname } = input;
  const search = input.search ?? "";
  const here = pathname + search;
  const from = (input.from ?? "").trim();
  // `from` 指向自己时等于没给：留在原地点的返回按钮会变成死键。
  if (from && from !== here && from !== pathname) {
    const parent = parentOf(pathname, search);
    // 来源页正好是层级父级（单曲页 → 历史版本就是这种）时用父级页名，
    // 按钮读起来是「单曲」；跨模块跳转没有更准确的页名，只能显示「返回」。
    return { to: from, label: parent.to === from ? parent.label : "返回", fromState: true };
  }
  const parent = parentOf(pathname, search);
  return { to: parent.to, label: parent.label, fromState: false };
}
