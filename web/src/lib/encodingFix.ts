/**
 * 编码体检页的修复计划（#912 / 父单 #1）。
 *
 * 歧义行（`status=ambiguous`）以前是死胡同：扫描接口已经给出「哪两种编码在打平的
 * 候选」，页面却把它们整段丢掉，于是「编码」列恒为「—」、「置信度」列恒为「待确认」，
 * 用户既看不出在纠结什么，也没有「我确认选这个」的出口。
 *
 * 这里只放两个纯函数：
 * - [`parseCandidates`]：把接口上的 `<编码>: <解码后的文本>` 字符串拆成结构化候选；
 * - [`buildFixJobs`]：算出「这次点执行修复，到底要写哪几条」——repair 行照旧，
 *   歧义行只有**用户显式选了候选**才进计划（页面默认不替用户选，见 README 的「歧义不写」）。
 *
 * **本文件只依赖类型**，`scripts/encoding-fix-jobs.test.mjs` 用 Node 原生 TS 直接 import
 * （同 `lib/audioFormat.ts` 的约定）。
 */

/** 一个候选解释：编码名 + 按该编码解出来的文本。 */
export interface EncCandidate {
  encoding: string;
  text: string;
}

/** `buildFixJobs` / `parseCandidates` 需要的行形状（`EncRow` 满足它）。 */
export interface EncRowLike {
  track_id: number;
  field: string;
  current: string;
  proposed: string | null;
  status: string;
  candidates: EncCandidate[];
}

/** 一条待写入的修复。`from`/`to` 直接喂给 `/api/patches`。 */
export interface FixJob {
  track_id: number;
  field: string;
  from: string;
  to: string;
}

/** 选择状态的键：同一首曲目可能有多个字段各占一行，必须按字段区分。 */
export function rowKey(row: Pick<EncRowLike, "track_id" | "field">): string {
  return `${row.track_id}:${row.field}`;
}

/**
 * 接口的 `candidates` → 结构化候选。
 *
 * 后端口径（`crates/mt-server/src/encoding_scan.rs`）是 `format!("{}: {}", label, text)`。
 * 编码名（GB18030 / BIG5 / Shift-JIS / cp1252）里不会出现冒号，所以只切**第一处** `": "`，
 * 文本里自带的冒号原样保留。
 *
 * 容忍三种输入，坏数据一律丢掉而不是编一个：
 * - 字符串（当前后端）：`"GB18030: 晴天"`；
 * - 对象（将来后端结构化时不用再改前端）：`{encoding, text}`；
 * - 其它（`undefined` / `null` / 数字）：整体返回空数组。
 */
export function parseCandidates(raw: unknown): EncCandidate[] {
  if (!Array.isArray(raw)) return [];
  const out: EncCandidate[] = [];
  for (const item of raw) {
    if (typeof item === "string") {
      const sep = item.indexOf(": ");
      if (sep < 0) {
        const encoding = item.trim();
        // 没有文本的候选修不了东西，但编码名仍然可以让用户看见「它在纠结哪个」。
        if (encoding) out.push({ encoding, text: "" });
        continue;
      }
      const encoding = item.slice(0, sep).trim();
      if (encoding) out.push({ encoding, text: item.slice(sep + 2) });
      continue;
    }
    if (item && typeof item === "object") {
      const obj = item as { encoding?: unknown; text?: unknown };
      const encoding = typeof obj.encoding === "string" ? obj.encoding.trim() : "";
      const text = typeof obj.text === "string" ? obj.text : "";
      if (encoding) out.push({ encoding, text });
    }
  }
  return out;
}

/** 选中编码能解出的文本；没选 / 候选里没有这个编码 / 文本为空都返回 null（不写）。 */
export function candidateText(
  row: Pick<EncRowLike, "candidates">,
  encoding: string | undefined | null,
): string | null {
  if (!encoding) return null;
  const found = row.candidates.find((c) => c.encoding === encoding);
  return found && found.text ? found.text : null;
}

/**
 * 这一轮要写的条目。
 *
 * - `repair` 行：恒进计划（`proposed` 为空则跳过——没有目标值就无从写）；
 * - `ambiguous` 行：只有 `picks` 里按 [`rowKey`] 选了候选，**且**该候选能解出文本时才进；
 * - 其它状态（`ok` / `not-repairable` 等）：不进。
 *
 * 顺序保持入参顺序，写入是一次一条、失败计数，所以顺序对用户可见（历史页按写入顺序）。
 */
export function buildFixJobs(
  rows: readonly EncRowLike[],
  picks: Readonly<Record<string, string>> = {},
): FixJob[] {
  const jobs: FixJob[] = [];
  for (const row of rows) {
    if (row.status === "repair") {
      if (row.proposed) {
        jobs.push({ track_id: row.track_id, field: row.field, from: row.current, to: row.proposed });
      }
      continue;
    }
    if (row.status !== "ambiguous") continue;
    const to = candidateText(row, picks[rowKey(row)]);
    if (to) {
      jobs.push({ track_id: row.track_id, field: row.field, from: row.current, to });
    }
  }
  return jobs;
}

/**
 * 一轮修复结束后要显示的那句话（#916 / 父单 #1）。
 *
 * 之前页面把「这一轮到底提交了几条」写成 `jobs.slice(0, 100).length`：清单上写着 520 条、
 * 实际只提交 100 条，提示还是「修复完成」。用户看不出 420 条压根没动过。
 * 这里把口径收成一句话，**总数由调用方原样传来**（不做任何上限），
 * 于是「提示里的共 N 条」必然等于「真正提交出去的条数」。
 */
export interface FixOutcome {
  /** `empty`：没有可修的条目；`success`：全部成功；`partial`：有成功有失败；`failed`：一条都没成。 */
  tone: "empty" | "success" | "partial" | "failed";
  text: string;
}

export function fixOutcome(counts: { total: number; ok: number; fail: number }): FixOutcome {
  const total = Math.max(0, Math.trunc(counts.total));
  if (total === 0) return { tone: "empty", text: "没有可自动修复的条目" };
  const ok = Math.max(0, Math.trunc(counts.ok));
  const fail = Math.max(0, Math.trunc(counts.fail));
  const head = `成功 ${ok} 条 / 共 ${total} 条`;
  if (fail === 0) return { tone: "success", text: `修复完成：${head}` };
  const tail = `失败 ${fail} 条（只读模式或文件不可写）`;
  if (ok === 0) return { tone: "failed", text: `修复失败：${head}，${tail}` };
  return { tone: "partial", text: `部分完成：${head}，${tail}` };
}

export interface FixRun {
  total: number;
  ok: number;
  fail: number;
}

/** 一条修复的逐条结果（#931）：页面拿它做「哪几条写了、哪几条失败」的逐行回执。 */
export interface FixResult {
  job: FixJob;
  ok: boolean;
}

/**
 * 逐条结果 → 按行键（`track_id:field`）索引的回执（#931 / 父单 #1）。
 *
 * 页面按同一把 [`rowKey`] 查表，所以同一首曲目的 title 与 album 两行互不覆盖；
 * 后写的同键结果覆盖先写的（一次运行里同一行只会提交一次，这里只是把口径钉死）。
 */
export function receiptByRow(results: readonly FixResult[]): Record<string, "ok" | "fail"> {
  const out: Record<string, "ok" | "fail"> = {};
  for (const r of results) out[rowKey(r.job)] = r.ok ? "ok" : "fail";
  return out;
}

/**
 * 上一轮失败的那几条（#935 / 父单 #1）。
 *
 * `#931` 把逐条回执挂到了行上，但失败的行只是个徽标：想再试一次只能重跑整份计划，
 * 已经写进去的条目会被重新提交一遍（幂等键又是新的，等于白写一次）。
 *
 * `jobs` **必须是上一轮真正提交出去的那份计划**，不能拿重新体检后的清单重算：
 * 修好的行已经从 `repair` 消失、歧义行的选择也可能变过，重算出来的和上一轮不是同一批。
 */
export function retryJobs(
  jobs: readonly FixJob[],
  receipt: Readonly<Record<string, "ok" | "fail">>,
): FixJob[] {
  return jobs.filter((job) => receipt[rowKey(job)] === "fail");
}

/**
 * 重试结果并进旧回执（#935）。
 *
 * 重试只提交失败的那几条，所以旧回执里「成功」的行这次压根没有结果；
 * 直接用 `receiptByRow(results)` 整体覆盖会把这些行上的徽标抹掉，用户会以为它们没写。
 */
export function mergeReceipt(
  prev: Readonly<Record<string, "ok" | "fail">>,
  results: readonly FixResult[],
): Record<string, "ok" | "fail"> {
  return { ...prev, ...receiptByRow(results) };
}

/**
 * 逐条提交修复计划，并把「一共几条 / 成功几条 / 失败几条」数出来（#916 / 父单 #1）。
 *
 * 把循环搬到这里，是为了让「清单上有多少条就提交多少条」这件事**可断言**：
 * 页面只负责给 `apply`（一次 `/api/patches`），条数由本函数数。
 * 单条失败不影响后面的条目（一次只读/不可写不该让剩下 400 条全放弃），
 * 顺序保持入参顺序（历史页按写入顺序展示）。
 *
 * `onResult`（#931）：每提交完一条就回调一次，页面拿它做逐行回执；
 * 可选是为了让「只关心计数」的调用方（与既有用例）不必改签名。
 */
export async function runFixAll(
  jobs: readonly FixJob[],
  apply: (job: FixJob) => Promise<unknown>,
  onResult?: (result: FixResult) => void,
): Promise<FixRun> {
  let ok = 0;
  let fail = 0;
  for (const job of jobs) {
    let written = true;
    try {
      await apply(job);
      ok += 1;
    } catch {
      fail += 1;
      written = false;
    }
    onResult?.({ job, ok: written });
  }
  return { total: jobs.length, ok, fail };
}
