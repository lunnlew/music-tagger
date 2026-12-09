/**
 * 导出页「列勾选」到底对哪些格式生效（#957 / `accepted-residuals.md` R78）。
 *
 * 只有 CSV 按勾选裁剪列；JSON 是全字段备份、M3U8 只有顺序与路径、`.mtlib` 是换机包，
 * 它们恒导出各自的全集。页面以前把这三种格式也写成「列勾选生效」，用户取消勾选流派后
 * 在 JSON 里仍能看到流派，自然会以为勾选坏了。
 *
 * 单独抽成纯函数是为了能在 `web/scripts/export-field-scope.test.mjs` 里钉住四种格式，
 * 而不必渲染整页（仓库没有组件测试框架）。
 */
export function fieldSelectionApplies(format: string): boolean {
  return format === "CSV";
}
