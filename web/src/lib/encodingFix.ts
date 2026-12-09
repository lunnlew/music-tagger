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
