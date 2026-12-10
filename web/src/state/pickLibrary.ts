/**
 * 初始库的选择规则（#1008）。
 *
 * 以前：`libraries.find(saved) ?? libraries[0]` —— 没有记录时永远选列表第一条，
 * 本机第一条恰好是 0 首的测试库，界面显示「这个库还没有曲目」，用户第一反应
 * 是数据丢了。
 *
 * 现在：有记录且库还在 → 用它；否则选**曲目最多**的库（空库不抢焦点）；
 * 全都为空时退回第一条（保持可预测）。
 */

export interface PickableLibrary {
  id: number;
  trackCount: number;
}

export function pickInitialLibrary<T extends PickableLibrary>(
  libraries: readonly T[],
  savedId: number | null,
): T | null {
  if (libraries.length === 0) return null;
  if (savedId !== null) {
    const saved = libraries.find((l) => l.id === savedId);
    if (saved) return saved;
  }
  return libraries.reduce((best, l) => (l.trackCount > best.trackCount ? l : best), libraries[0]);
}
