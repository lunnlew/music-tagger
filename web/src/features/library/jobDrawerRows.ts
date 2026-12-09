/**
 * 任务抽屉（`JobDrawer`）的可见行口径（#966）。
 *
 * 病根：抽屉把任务列表写死成 `items.slice(0, 6)`。长时间扫描期间又跑过几次
 * 刮削 / 入库后，`running` 的那条会排到 6 位以后——用户在抽屉里既看不到它，
 * 也点不到「暂停 / 取消」，只能去任务页找；而抽屉里没有任何「还有更多」的提示，
 * 看到的就是全部，容易误以为任务已经不在。
 *
 * 这里只回答两件事：抽屉该显示哪几行、还有几行没显示。抽屉只负责渲染。
 */

/** 抽屉一屏显示几行（沿用旧实现的 6 行，界面外观不因此变化）。 */
export const JOB_DRAWER_ROWS = 6;

/** 抽屉只关心这几个字段，抽出来让测试不必造完整 `JobRow`。 */
export interface JobLike {
  id: number;
  status: string;
  created_at?: number;
}

export interface DrawerJobs<T> {
  /** 抽屉里要渲染的行。 */
  visible: T[];
  /** 被折叠掉的行数（0 = 不渲染「还有 N 个任务」）。 */
  hidden: number;
}

/**
 * 抽屉该显示哪些任务。
 *
 * - 总数 ≤ 6：**原样返回**（外观与旧实现逐行一致，排序也不动）；
 * - 总数 > 6：`running` 的**全部**优先（正在跑的一条都不能被挤掉，
 *   哪怕它比 6 条都老），其余按 `created_at` 新→旧补齐到 6 行；
 * - `running` 多于 6 条时全部显示（上限只约束补位的普通任务）。
 */
export function drawerJobs<T extends JobLike>(
  items: readonly T[],
  rows: number = JOB_DRAWER_ROWS,
): DrawerJobs<T> {
  const list = [...items];
  const limit = Number.isFinite(rows) ? Math.max(0, Math.trunc(rows)) : 0;
  if (list.length <= limit) return { visible: list, hidden: 0 };

  const running = list.filter((j) => j.status === "running");
  const rest = list
    .filter((j) => j.status !== "running")
    // 稳定排序：同 `created_at`（或都没有）时保持接口给的相对顺序。
    .map((j, i) => ({ j, i }))
    .sort((a, b) => (b.j.created_at ?? 0) - (a.j.created_at ?? 0) || a.i - b.i)
    .map((x) => x.j);

  const visible = [...running, ...rest].slice(0, Math.max(limit, running.length));
  return { visible, hidden: list.length - visible.length };
}
