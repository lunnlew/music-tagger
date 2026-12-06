/**
 * 整理归档「本次执行结果」逐行原因的中文键映射。
 *
 * 后端 `apply_organize` 逐行给出两个东西：
 *   - `reason_code`：稳定机器码（`in-place` / `target-exists` / `batch-conflict` …）；
 *   - `reason`：中文原文（保留给 `failures` 摘要与旧调用方）。
 *
 * 直接把 `reason` 铺给用户，英文与繁体界面显示的就是中文（#514 第 4 条）。
 * 复核页早就用「原因码 → i18n 键 → t()」解过同一类问题
 * （`web/src/features/review/reasonLabel.ts`），这里沿用同一口径：
 * 码先翻成中文 i18n 键，再交给 `t()` 落到当前语言。
 *
 * 查不到码时原样显示 `reason`——后端将来加新码，界面也不该变空白。
 */

/** 逐行结果里跟原因有关的字段（`OrganizeReportRow` 的子集，便于单测）。 */
export interface OrganizeReasonRow {
  reason?: string | null;
  reason_code?: string | null;
  /** 同批里先占住目标的那首的 track_id；只有批内冲突有值。 */
  conflict_with?: number | null;
}

/** 与 i18n 的 `t()` 同形：第二个参数是变量表。 */
export type Translate = (key: string, vars?: Record<string, string | number>) => string;

/** 批内冲突带曲目号：「与第 {id} 首目标相同」。 */
const BATCH_CONFLICT_WITH_ID = "与第 {id} 首目标相同";

/** 锁的原因码带作用域后缀（`locked:dir` / `locked:library` / `locked:track`），
 *  只能按前缀识别——界面上要的是「被锁阻止」，作用域留在 `failures` 摘要里。 */
const LOCKED_PREFIX = "locked:";

const LOCKED_KEY = "被锁阻止";

/** 固定原因码 → 中文 i18n 键（中文是源语言，dict.en / dict.zh-hant 提供译文）。 */
export const ORGANIZE_REASON_KEY: Record<string, string> = {
  "in-place": "已就位",
  "target-exists": "目标已存在",
  "batch-conflict": "与同批其他曲目的目标相同",
  locked: LOCKED_KEY,
  "missing-field": "缺字段",
  "no-root": "无库根",
  "no-library": "无所属库",
  "source-missing": "源不存在",
  "journal-failed": "记反向清单失败",
  "lock-failed": "锁查询失败",
  "plan-status": "预演状态异常",
};

/**
 * 整理页会显示的全部原因文案键。
 *
 * i18n 词典必须覆盖这些键，否则英文/繁体界面会漏出中文（#514 第 4 条）。
 */
export const ORGANIZE_REASON_KEYS: string[] = [
  ...Object.keys(ORGANIZE_REASON_KEY).map((code) => ORGANIZE_REASON_KEY[code]),
  BATCH_CONFLICT_WITH_ID,
];

/** 查表；用 hasOwnProperty 挡掉原型链上的 `toString` / `constructor` 之类。 */
function lookup(code: string): string | undefined {
  return Object.prototype.hasOwnProperty.call(ORGANIZE_REASON_KEY, code)
    ? ORGANIZE_REASON_KEY[code]
    : undefined;
}

/**
 * 把一行执行结果的原因翻成当前语言的文案。
 *
 * - 有码 → 查表得到中文 i18n 键 → `t()`；批内冲突带上曲目号。
 * - 没码 / 查不到码 → 原样显示 `reason`（带运行时细节的原因不给码，
 *   例如 OS 错误原文，见后端 `apply_organize`）。
 */
export function organizeReasonLabel(row: OrganizeReasonRow, t: Translate): string {
  const code = row.reason_code;
  if (!code) return row.reason ?? "";
  if (code === "batch-conflict" && row.conflict_with != null) {
    return t(BATCH_CONFLICT_WITH_ID, { id: row.conflict_with });
  }
  if (code.startsWith(LOCKED_PREFIX)) return t(LOCKED_KEY);
  const key = lookup(code);
  return key === undefined ? (row.reason ?? "") : t(key);
}
