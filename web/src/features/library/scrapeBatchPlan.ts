/**
 * 批量刮削的分批与汇总（#489 验收 2）。
 *
 * 背景：`/api/scrape/batch` 单次最多 10 首（服务端 `MAX=10`，避免一次持有
 * 全局锁 30–60 秒）。旧实现直接把选中项 `slice(0, 10)`——选了 16 首就静默
 * 只处理前 10 首，「漏处理」既不提示也不可恢复。
 *
 * 这里把它拆成纯函数：先剔掉已锁定项，再按 10 首切块。界面按块顺序执行，
 * 每块完成后回报「已处理 N/总数」。纯函数让「16 首必须处理 16 首」可以直接
 * 用断言钉住，不必渲染整页。
 */

/** 服务端单次批量上限，与 `crates/mt-server/src/routes/scrape.rs` 的 `MAX` 一致。 */
export const SCRAPE_BATCH_MAX = 10;

export interface ScrapeBatchPlan {
  /** 需要刮削的曲目（已剔除锁定项），保持用户选择顺序 */
  ids: number[];
  /** 按上限切好的块，顺序执行 */
  batches: number[][];
  /** 选中但已锁定、不会被执行的数量 */
  lockedCount: number;
  /** 用户实际选中的数量（含锁定项） */
  selectedCount: number;
}

/** 剔除锁定项后按 `max` 切块。任何曲目都只能出现在一个块里。 */
export function planScrapeBatches(
  selected: readonly number[],
  lockedTargets: ReadonlySet<string>,
  max: number = SCRAPE_BATCH_MAX,
): ScrapeBatchPlan {
  if (!Number.isFinite(max) || max < 1) throw new RangeError(`max 必须是正整数，收到 ${max}`);
  const ids = selected.filter((id) => !lockedTargets.has(String(id)));
  const batches: number[][] = [];
  for (let i = 0; i < ids.length; i += max) batches.push(ids.slice(i, i + max));
  return {
    ids,
    batches,
    lockedCount: selected.length - ids.length,
    selectedCount: selected.length,
  };
}

/** 服务端单条建议的最小形状（与 `scrapeApi.batch` 返回一致）。 */
export interface ScrapeBatchItem {
  track_id: number;
  ok: boolean;
  proposals: unknown[];
}

/** 一块的执行结果。 */
export interface ScrapeRun {
  /** 这一块实际发出去的曲目 id（服务端可能少返回，据此算「没回来的」） */
  sent: readonly number[];
  items: ScrapeBatchItem[];
  /** 写入成功后计入 applied 的曲目；写入失败计入 failed */
  applied: number;
  failed: number;
}

export interface ScrapeSummary {
  /** 有建议且写成功的曲目数 */
  applied: number;
  /** 无建议 / 置信度不足 / 服务端 ok=false / 请求没回来的曲目数 */
  skipped: number;
  /** 有建议但补丁写入失败的曲目数 */
  failed: number;
  /** 计划处理的曲目总数（= 选中数 − 锁定数） */
  planned: number;
  /** 实际拿到返回的曲目数：小于 planned 说明有块没跑完（停止/异常） */
  processed: number;
}

/**
 * 汇总多块结果。
 *
 * `planned` 取计划要处理的曲目数，而不是各块返回之和——停止时块数会少于
 * 计划，界面要能说清「16 选中，只处理了 10」。每块用 `sent` 与自己 items
 * 的差算「请求了但没回来」的曲目（服务端截断/失败），计 skipped 而不是
 * 冒充 applied。
 */
export function summarizeScrapeRuns(runs: readonly ScrapeRun[], planned: number): ScrapeSummary {
  let applied = 0;
  let skipped = 0;
  let failed = 0;
  let processed = 0;
  for (const run of runs) {
    applied += run.applied;
    failed += run.failed;
    processed += run.items.length;
    // 发出去但没返回的曲目：没有建议可写，计 skipped（不是写入失败）。
    skipped += Math.max(0, run.sent.length - run.items.length);
    for (const it of run.items) {
      if (!it.ok || it.proposals.length === 0) skipped += 1;
    }
  }
  return { applied, skipped, failed, planned, processed };
}
