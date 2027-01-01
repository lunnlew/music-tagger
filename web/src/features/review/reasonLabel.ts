/**
 * 复核队列 `reason` 的展示映射。
 *
 * 后端 `queue_for_review` 把被分级/精度拦下的字段写进提案时，字段级
 * `reason` 是门控机器码（`low_confidence` / `policy:L1_fill_only` …）。
 * 直接铺给用户会看到 `policy:L1_fill_only` 这种内部标识，所以在这里
 * 统一翻成中文键再交给 t()。
 *
 * 普通刮削提案的 `reason` 是来源标签（「AcoustID 指纹命中 90%」「文本召回」），
 * 没有对应映射 → 原样透传；未知的门控码同样透传，避免后端新增码时界面显示空白。
 */

type Translate = (key: string) => string;

/** 固定门控码 → 中文 i18n 键（中文是源语言，dict.en / dict.zh-hant 提供译文） */
const REASON_KEY: Record<string, string> = {
  low_confidence: "置信度不足",
  // 交互式接受与自动/批量走同一道闸门后，低分文本兜底提案也会以这个码被拦下。
  no_confidence: "未带置信度",
  "policy:L0": "L0 只建议",
  "policy:L1_fill_only": "L1 只补空，不覆盖已有值",
  "policy:overwrite_not_allowed": "当前级别不允许覆盖已有值",
  // #823 / #461 残余 1：这一维有两个来源说法不同，必须先裁决再谈覆盖。
  "policy:conflict_pending": "这一项有其它来源的不同值，先裁决再覆盖",
  // 识别层判「不确定」：top1 与 top2 分差不足，自动/批量接受一律转人工。
  "policy:ambiguous": "有两个接近的候选，需人工确认",
  "policy:low_trust": "来源可信度不足，不自动覆盖已有值",
  "policy:L1": "被分级拦下",
  "policy:L2": "被分级拦下",
  "policy:L3": "被分级拦下",
  "policy:L4": "被分级拦下",
};

/** 总门槛码带动态阈值，例如 `policy:below_floor:0.60`，只能按前缀识别。 */
const BELOW_FLOOR_PREFIX = "policy:below_floor:";

/**
 * 按档熔断的降级码同样带动态下界，例如 `policy:band_degraded:0.812`
 * （#10 AC3 选项 A / #473 写入 `patches.rs`）。不翻它，复核队列会直接显示
 * `policy:band_degraded:0.812` 这种内部标识。
 */
const BAND_DEGRADED_PREFIX = "policy:band_degraded:";

/**
 * 逐字段相似度不足的覆盖拦截码，例如 `policy:field_low_confidence:0.62<0.90`
 * （#9 AC1：整体分够不代表这一维够像）。分数与阈值都嵌在码里，只能按前缀识别。
 */
const FIELD_LOW_CONFIDENCE_PREFIX = "policy:field_low_confidence:";

/**
 * 候选分差不足的覆盖拦截码，例如 `policy:low_margin:0.03<0.10`
 * （#9 AC1 / #461 残余 1）：整体分再高，只赢第二名 0.03 分也不许覆盖已有值。
 * 两个数字都嵌在码里，只能按前缀识别；不翻的话复核队列会直接显示
 * `policy:low_margin:0.03<0.10` 这种内部标识 —— 而它恰恰是「为什么没自动覆盖」
 * 最常出现的那个答案。
 */
const LOW_MARGIN_PREFIX = "policy:low_margin:";

/** 锁码带作用域后缀（`locked:field` / `locked:track` / `locked:library` …），按前缀识别。 */
const LOCKED_PREFIX = "locked:";

export function reasonLabel(reason: string | null | undefined, t: Translate): string {
  if (reason === null || reason === undefined) return "";
  if (reason === "locked:field") return t("字段已锁定");
  if (reason === "locked:track") return t("曲目已锁定");
  if (reason.startsWith(LOCKED_PREFIX)) return t("已锁定");
  if (reason.startsWith(BELOW_FLOOR_PREFIX)) return t("置信度不足");
  if (reason.startsWith(BAND_DEGRADED_PREFIX)) return t("本档抽检精度失准，已降级为建议");
  if (reason.startsWith(FIELD_LOW_CONFIDENCE_PREFIX))
    return t("这一维的相似度不足，不覆盖已有值");
  if (reason.startsWith(LOW_MARGIN_PREFIX)) return t("第一名领先太少，不覆盖已有值");
  const key = REASON_KEY[reason];
  return key === undefined ? reason : t(key);
}
