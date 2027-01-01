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

/**
 * 一次 `/api/scrape/batch` 响应里的影子跨组汇总（服务端 `album_shadow` 键）。
 *
 * 只在 `shadow` 档、且这批确实有组参与比对时出现；`legacy` 档没有这个键。
 * 服务端按**本次响应**的曲目算（#802），所以它只覆盖这一块，跨块要自己相加。
 */
export interface AlbumShadowSummary {
  /** 参与比对的组数（本块） */
  groups: number;
  /** 参与比对的曲目数（各组 `tracks` 之和） */
  tracks: number;
  /** 会改变条数（各组 `changed` 之和） */
  changed: number;
  /** 源里没配上的曲目数（各组 `unmatched` 之和） */
  unmatched: number;
  /**
   * 报告口径说明码（#790 验收 3）：`current_errors_offline_only`。
   * 「现在有多少条是错的」要正确答案做基准，运行期算不出来——只有离线
   * `mt-eval shadow` 给得出；界面据此在影子那句后面补一句说明。
   */
  note?: string;
}

/**
 * 影子汇总的说明码（与 `crates/mt-server/src/album_shadow.rs` 的
 * `NOTE_CURRENT_ERRORS_OFFLINE_ONLY` 是同一份契约）：「现在有多少条是错的」
 * 要正确答案做基准，运行期算不出来，只有离线 `mt-eval shadow` 给得出。
 */
export const SHADOW_NOTE_CURRENT_ERRORS_OFFLINE_ONLY = "current_errors_offline_only";

/** 服务端单条建议的最小形状（与 `scrapeApi.batch` 返回一致）。 */
export interface ScrapeBatchItem {
  track_id: number;
  ok: boolean;
  proposals: unknown[];
  /** 整条建议的置信度：交互式写入与「全部接受」共用同一道闸门，提交时必须带上 */
  score?: number | null;
}

/** `POST /api/patches` 的写入结果里本模块关心的字段（与 `WriteResultDto` 一致）。 */
export interface ScrapePatchOutcome {
  outcome?: string | null;
  skipped?: readonly { field: string; reason: string }[];
}

/**
 * 这次补丁写入是否被门控拦下（需要计「跳过」而不是「已刮削」）。
 *
 * 口径与 `acceptTargets.acceptSucceeded` / 后端 `patches::is_gate_code` 相同：
 * `outcome=skipped` 整条没写；`outcome=written` 但仍有被 `policy:*` /
 * `low_confidence` / `no_confidence` 拦下的字段时，那些字段留在复核队列，
 * 不能算整首已接受。纯字段锁跳过的部分写入仍按成功计（与全部接受一致）。
 * 这里不直接 import acceptTargets：`node --test` 直接加载本文件时，无扩展名的
 * 运行时 import 在 ESM 下解析不了；改动口径时两处与后端一起改。
 */
function patchBlocked(res: ScrapePatchOutcome | void | null): boolean {
  if (res == null) return false;
  if (res.outcome === "skipped") return true;
  return (res.skipped ?? []).some(
    (s) =>
      s.reason.startsWith("policy:") ||
      s.reason === "low_confidence" ||
      s.reason === "no_confidence",
  );
}

/** 批量刮削的运行闸：可暂停、可继续，停止不可逆（#755）。 */
export type ScrapeGateState = "running" | "paused" | "stopped";

export interface ScrapeGate {
  state(): ScrapeGateState;
  /** 已停止时忽略：停止不可逆，暂停不能把停止「盖回去」 */
  pause(): void;
  resume(): void;
  stop(): void;
  /** 轮到下一块了吗：`true` = 继续，`false` = 停止。暂停期间**不返回**，等 resume/stop。 */
  waitTurn(): Promise<boolean>;
}

/**
 * 建一个运行闸（#755：批量刮削的暂停/继续）。
 *
 * 为什么是「闸」而不是在循环里读一个 boolean：暂停必须**真的让循环停住**
 * （而不是每块之间看一眼再往下跑），否则「暂停时不再开始下一批」只是巧合。
 * 这里用 promise 等待，暂停期间循环既不发送请求也不空转轮询；`resume()` 放行，
 * `stop()` 直接以 `false` 唤醒——于是「暂停中按停止」也不会卡死。
 *
 * 已写入的统计不放在闸里：循环外面的 `runs` 累加，暂停/继续不改它。
 */
export function createScrapeGate(): ScrapeGate {
  let state: ScrapeGateState = "running";
  const waiters: Array<(go: boolean) => void> = [];
  const flush = (go: boolean) => {
    for (const w of waiters.splice(0)) w(go);
  };
  return {
    state: () => state,
    pause() {
      if (state === "stopped") return;
      state = "paused";
    },
    resume() {
      if (state !== "paused") return;
      state = "running";
      flush(true);
    },
    stop() {
      state = "stopped";
      flush(false);
    },
    waitTurn() {
      if (state === "stopped") return Promise.resolve(false);
      if (state === "running") return Promise.resolve(true);
      return new Promise<boolean>((resolve) => waiters.push(resolve));
    },
  };
}

/** 跑一块要用的外部动作（真实实现走 `scrapeApi.batch` / `tracksApi.patch`）。 */
export interface ScrapePlanDeps {
  scrape(ids: readonly number[]): Promise<{ items: ScrapeBatchItem[]; album_shadow?: AlbumShadowSummary }>;
  /** 把一首的建议写进库；抛错算写入失败；返回被门控拦下的结果算跳过（不是已刮削） */
  patch(item: ScrapeBatchItem): Promise<ScrapePatchOutcome | void>;
  /** 每块结束后回报累计进度（暂停期间不回报——没有新结果） */
  onProgress?(runs: readonly ScrapeRun[], summary: ScrapeSummary): void;
}

export interface ScrapePlanResult {
  runs: ScrapeRun[];
  summary: ScrapeSummary;
  /** 有块没跑：被停止打断（暂停不会让这个函数提前返回，它只是等着） */
  stopped: boolean;
}

/**
 * 按闸逐块执行，返回累计结果（#755）。
 *
 * 闸在**每块开始前**检查一次：暂停时当前块跑完就停在那里，恢复后从下一块继续；
 * 已写入的 `runs` 一直累加，所以「暂停 → 继续 → 计数不丢」是可断言的，
 * 不用去猜 React 里某个 state 有没有被重置。
 */
export async function runScrapePlan(
  plan: ScrapeBatchPlan,
  gate: ScrapeGate,
  deps: ScrapePlanDeps,
): Promise<ScrapePlanResult> {
  const runs: ScrapeRun[] = [];
  const planned = plan.ids.length;
  for (const batch of plan.batches) {
    if (!(await gate.waitTurn())) break;
    const r = await deps.scrape(batch);
    let applied = 0;
    let failed = 0;
    let blocked = 0;
    for (const it of r.items) {
      if (!it.ok || it.proposals.length === 0) continue;
      try {
        const res = await deps.patch(it);
        if (patchBlocked(res)) blocked += 1;
        else applied += 1;
      } catch {
        failed += 1;
      }
    }
    runs.push({ sent: batch, items: r.items, applied, failed, blocked, album_shadow: r.album_shadow });
    deps.onProgress?.(runs, summarizeScrapeRuns(runs, planned));
  }
  return {
    runs,
    summary: summarizeScrapeRuns(runs, planned),
    stopped: runs.length < plan.batches.length,
  };
}

/** 一块的执行结果。 */
export interface ScrapeRun {
  /** 这一块实际发出去的曲目 id（服务端可能少返回，据此算「没回来的」） */
  sent: readonly number[];
  items: ScrapeBatchItem[];
  /** 写入成功后计入 applied 的曲目；写入失败计入 failed */
  applied: number;
  failed: number;
  /** 写入被写入门控拦下（字段留在复核队列）的曲目；计入 summary.skipped，不冒充 applied */
  blocked?: number;
  /** 这一块的响应带来的影子跨组汇总；`legacy` 档没有（`undefined`） */
  album_shadow?: AlbumShadowSummary;
}

export interface ScrapeSummary {
  /** 有建议且写成功的曲目数 */
  applied: number;
  /** 无建议 / 置信度不足 / 服务端 ok=false / 写入被门控拦下 / 请求没回来的曲目数 */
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
    // 写入被门控拦下的曲目（ok=true 且有建议，但写入门控没放行）：计 skipped，
    // 不能因为「请求成功返回」就冒充已刮削。
    skipped += run.blocked ?? 0;
    processed += run.items.length;
    // 发出去但没返回的曲目：没有建议可写，计 skipped（不是写入失败）。
    skipped += Math.max(0, run.sent.length - run.items.length);
    for (const it of run.items) {
      if (!it.ok || it.proposals.length === 0) skipped += 1;
    }
  }
  return { applied, skipped, failed, planned, processed };
}

/**
 * 汇总一次批量刮削的影子结果（#15 AC2「报告含改变条数」）。
 *
 * 每一块的数字来自**服务端**响应里的 `album_shadow`（#802：服务端按本次响应的
 * 曲目去重后给出 `groups / tracks / changed / unmatched`）。前端**只跨块相加**，
 * 不去碰逐首 payload —— 逐首相加会把同一张专辑重复算 N 次（8 首一组就把「会改 3 条」
 * 报成 24 条），而客户端拿不到服务端那个归一化分组键，自己再去重只能做到近似。
 *
 * 跨块相加是对的：每块发出去的曲目互不重叠，每块的汇总只覆盖自己那 10 首。
 * **不能「同一张专辑只留第一块」** —— 12 首的专辑会被切成 10 + 2 两块，两块各自
 * 分组、各自给出 4 条与 2 条，取第一块会让界面少报 2 条（验证会话 R1 抓到的阻塞）。
 *
 * 所有块都没有这个键（`legacy` 档 / 平铺库 / 没拿到源曲目表）⇒ 返回 `null`，
 * 界面据此**不显示**影子那句，legacy 的文案一个字都不变。
 */
export function summarizeAlbumShadow(runs: readonly ScrapeRun[]): AlbumShadowSummary | null {
  let groups = 0;
  let tracks = 0;
  let changed = 0;
  let unmatched = 0;
  let note: string | undefined;
  let seen = false;
  for (const run of runs) {
    const s = run.album_shadow;
    if (!s) continue;
    seen = true;
    groups += s.groups;
    tracks += s.tracks;
    changed += s.changed;
    unmatched += s.unmatched;
    // 说明码是**响应级**常量（各块同码），取第一个非空的即可；
    // 一块都没带（旧服务端）时保持 undefined，界面就不补那句说明。
    note ??= s.note;
  }
  return seen ? { groups, tracks, changed, unmatched, ...(note ? { note } : {}) } : null;
}
