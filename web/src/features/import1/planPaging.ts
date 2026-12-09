/**
 * 导入向导第 4 步「预览写入」的翻页（#944 / 父单 #1 / T80）。
 *
 * 病根：第 4 步的说明是「逐行确认会发生什么，确认后才写入」，但表格只渲染
 * 前 200 行（`(plan?.rows ?? []).slice(0, 200)`）。真实库 7 万首、一次 CSV
 * 导入常有上千行 —— 第 201 行往后的动作、匹配结果、要改的字段在界面上
 * **没有任何出口**，用户只能「看不见就执行导入」，与向导自己的承诺相反。
 *
 * 与 #939（历史页）/ #913（缺口页）/ #918（复核页）同一型，但有一处不同：
 * 这里**不需要**向后端翻页 —— `plan.rows` 一次就全在内存里（后端 `plan_import`
 * 返回整份计划），要抬起来的只是「显示多少行」这一个数。
 *
 * 所以本文件只放纯判定，组件负责渲染；口径与那三处分页保持一致。
 */

/** 一页大小（沿用老的 `slice(0, 200)` 口径，界面外观不因此变化）。 */
export const PLAN_PAGE_SIZE = 200;

/** 把外部传入的行数收敛成合法整数；非法值按 0 处理。 */
function toCount(value: number): number {
  return Number.isFinite(value) && value > 0 ? Math.floor(value) : 0;
}

/**
 * 当前应该显示多少行：封顶在总行数。
 *
 * `limit` 非法（NaN / 负数 / 0）时回到第一页 —— 组件在 `plan` 变化时会把
 * 状态重置成 `PLAN_PAGE_SIZE`，这里兜的是「别处传了脏值」的情形。
 */
export function planVisibleLimit(limit: number, total: number): number {
  const size = Number.isFinite(limit) && limit > 0 ? Math.floor(limit) : PLAN_PAGE_SIZE;
  return Math.min(size, toCount(total));
}

/** 还有多少行没显示。0 表示已经翻完，「加载更多」不该再出现。 */
export function planMoreRemaining(limit: number, total: number): number {
  const rows = toCount(total);
  return Math.max(0, rows - planVisibleLimit(limit, rows));
}

/** 点一次「加载更多」之后的可见行数：加一页，封顶在总行数。 */
export function planNextLimit(limit: number, total: number): number {
  const rows = toCount(total);
  return Math.min(planVisibleLimit(limit, rows) + PLAN_PAGE_SIZE, rows);
}

/**
 * 取当前要渲染的那一段。
 *
 * 放在这里而不是让组件自己 `slice`：渲染与「剩余行数」「已显示 N / 共 M 条」
 * 必须用同一个口径，否则底部写 N、表里却有 N+1 行这种漂移迟早出现。
 */
export function planVisibleRows<T>(rows: readonly T[], limit: number): T[] {
  return rows.slice(0, planVisibleLimit(limit, rows.length));
}

/**
 * 这条预览说明该用哪种口径（≥ 一页就换成翻页式说法）。
 *
 * **判据是「计划比一页长」，不是「当前没显示完」** —— 第一版按后者写，翻到
 * 最后一页时 `shown === total`，于是底部回退成「此处显示前 200 行」，
 * 而表格里明明 260 行全在（验证会话 2026-12-09 判 FAIL 的复现）。
 * 旧句子断言的是「只显示前 200 行」，这句话只在计划本身不超一页时才成立。
 */
export function planUsesPagedNote(total: number): boolean {
  return toCount(total) > PLAN_PAGE_SIZE;
}
