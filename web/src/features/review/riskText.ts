/**
 * 风险值的展示文本（复核页行内徽标 / 曲库队列条共用）。
 *
 * 后端 `risk` 是 0–1 的小数，界面一直按 `Math.round(risk * 100)` 的整数百分比
 * 展示（无 % 符号）。这里把口径收到一处，避免两处徽标各写一遍：
 * 0 → "0"，0.42 → "42"，1 → "100"。
 *
 * 非有限输入沿用既有渲染结果：JSX 直接渲染 `Math.round(NaN)` 显示 "NaN"、
 * `Infinity` 显示 "Infinity"。这里保持一致，不新增兜底文案（那属于产品口径）。
 */
export function riskText(risk: number): string {
  return String(Math.round(risk * 100));
}
